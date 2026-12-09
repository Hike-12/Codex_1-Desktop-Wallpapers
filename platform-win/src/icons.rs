use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{self, NonNull},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
};

use core_engine::icons::{Icon, IconLayout};
use windows::{
    Win32::{
        System::{
            Com::{
                CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize, IServiceProvider,
            },
            Variant::VARIANT,
        },
        UI::Shell::{
            Common::ITEMIDLIST, FOLDERVIEWMODE, IFolderView2, ILGetSize, IShellBrowser,
            IShellWindows, SID_STopLevelBrowser, SVGIO_ALLVIEW, SWC_DESKTOP, SWFO_NEEDDISPATCH,
            ShellWindows,
        },
    },
    core::Interface,
};
use windows_sys::{
    Win32::{
        Foundation::{GetLastError, HWND, INVALID_HANDLE_VALUE, POINT, RECT, SetLastError},
        Graphics::Gdi::MapWindowPoints,
        System::{
            Memory::{
                CreateFileMappingW, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
                MapViewOfFile3, PAGE_READWRITE, UnmapViewOfFile, UnmapViewOfFile2,
            },
            Threading::{OpenProcess, PROCESS_VM_OPERATION},
        },
        UI::{
            Controls::{LVIR_ICON, LVM_GETITEMRECT},
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                FindWindowExW, GetWindowThreadProcessId, IsWindowVisible, SendMessageW,
            },
        },
    },
    w,
};

const MAX_ICONS: i32 = 1024;

pub struct Reader {
    request: SyncSender<()>,
    results: Receiver<Snapshot>,
}

impl Reader {
    pub fn start() -> std::io::Result<Self> {
        let (request, pending) = mpsc::sync_channel(1);
        let (report, results) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("wallp-icons".into())
            .spawn(move || {
                let apartment = match Apartment::enter() {
                    Ok(apartment) => apartment,
                    Err(error) => {
                        eprintln!("wallp: desktop icons are unavailable: {error}");
                        return;
                    }
                };
                let mut failed = false;
                while pending.recv().is_ok() {
                    match apartment.sample() {
                        Ok(snapshot) => {
                            failed = false;
                            let _ = report.try_send(snapshot);
                        }
                        Err(error) if !failed => {
                            failed = true;
                            eprintln!("wallp: could not read desktop icons: {error}");
                        }
                        Err(_) => {}
                    }
                }
            })?;
        Ok(Self { request, results })
    }

    pub fn poll(&self) -> Option<Snapshot> {
        let snapshot = self.results.try_iter().last();
        let _ = self.request.try_send(());
        snapshot
    }
}

struct Apartment;

impl Apartment {
    fn enter() -> windows::core::Result<Self> {
        // The worker exclusively owns its COM objects and releases them before uninitializing.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        Ok(Self)
    }

    fn sample(&self) -> core_engine::Result<Snapshot> {
        // These read-only Shell calls run off the window event loop. PIDLs returned by
        // Item are owned by this thread and freed on every path by ItemId.
        unsafe {
            let shell: IShellWindows =
                CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)
                    .map_err(|error| format!("connect to Shell Windows: {error}"))?;
            let location = VARIANT::from(0_i32);
            let empty = VARIANT::default();
            let mut hwnd = 0;
            let services: IServiceProvider = shell
                .FindWindowSW(&location, &empty, SWC_DESKTOP, &mut hwnd, SWFO_NEEDDISPATCH)
                .map_err(|error| format!("find the Explorer desktop: {error}"))?
                .cast()?;
            let browser: IShellBrowser = services
                .QueryService(&SID_STopLevelBrowser)
                .map_err(|error| format!("open the desktop browser: {error}"))?;
            let shell_view = browser
                .QueryActiveShellView()
                .map_err(|error| format!("open the desktop view: {error}"))?;
            let coords = shell_view
                .GetWindow()
                .map_err(|error| format!("find the desktop view window: {error}"))?
                .0;
            let list = FindWindowExW(coords, ptr::null_mut(), w!("SysListView32"), ptr::null());
            let coords = if list.is_null() { coords } else { list };
            let folder: IFolderView2 = shell_view.cast()?;
            let mut spacing = windows::Win32::Foundation::POINT::default();
            folder
                .GetSpacing(&mut spacing)
                .map_err(|error| format!("read desktop icon spacing: {error}"))?;
            let spacing = [spacing.x.max(32), spacing.y.max(32)];
            let mut snapshot = Snapshot {
                spacing,
                icons: Vec::new(),
            };
            if IsWindowVisible(coords) == 0 {
                return Ok(snapshot);
            }
            let count = folder
                .ItemCount(SVGIO_ALLVIEW)
                .map_err(|error| format!("enumerate desktop icons: {error}"))?
                .clamp(0, MAX_ICONS);
            if count == 0 {
                return Ok(snapshot);
            }
            let rects = if list.is_null() {
                None
            } else {
                IconRects::new(list).ok()
            };
            // If the list view is inaccessible, the Shell view still supplies
            // item positions and the icon size in logical pixels.
            let mut icon_size = 0;
            if rects.is_none() {
                folder.GetViewModeAndIconSize(&mut FOLDERVIEWMODE::default(), &mut icon_size)?;
                icon_size = (icon_size * GetDpiForWindow(coords) as i32 + 48) / 96;
            }
            for index in 0..count {
                let Ok(pidl) = folder.Item(index) else {
                    continue;
                };
                let Some(pidl) = NonNull::new(pidl).map(ItemId) else {
                    continue;
                };
                let point = if let Some(rects) = &rects {
                    rects.center(index)
                } else {
                    folder
                        .GetItemPosition(pidl.0.as_ptr())
                        .ok()
                        .map(|position| POINT {
                            x: position.x + spacing[0] / 2,
                            y: position.y + icon_size / 2,
                        })
                };
                let Some(mut center) = point else {
                    continue;
                };
                SetLastError(0);
                if MapWindowPoints(coords, ptr::null_mut(), &mut center, 1) == 0
                    && GetLastError() != 0
                {
                    return Err(io::Error::last_os_error().into());
                }
                let bytes = std::slice::from_raw_parts(
                    pidl.0.as_ptr().cast::<u8>(),
                    ILGetSize(Some(pidl.0.as_ptr())) as usize,
                );
                let mut identity = DefaultHasher::new();
                bytes.hash(&mut identity);
                snapshot
                    .icons
                    .push(([center.x, center.y], (identity.finish() % 5) as u8));
            }
            Ok(snapshot)
        }
    }
}

// Explorer hosts a SysListView32 below SHELLDLL_DefView. Its item indices
// correspond to IFolderView::Item. LVIR_ICON excludes the variable-height label.
// Common-control messages do not marshal pointers between processes. Share one
// RECT for the snapshot and pass Explorer its own view of that same rectangle.
struct IconRects {
    list: HWND,
    process: OwnedHandle,
    local: MEMORY_MAPPED_VIEW_ADDRESS,
    remote: MEMORY_MAPPED_VIEW_ADDRESS,
}

impl IconRects {
    fn new(list: HWND) -> io::Result<Self> {
        unsafe {
            let mut pid = 0;
            if GetWindowThreadProcessId(list, &mut pid) == 0 {
                return Err(io::Error::last_os_error());
            }
            let process = OpenProcess(PROCESS_VM_OPERATION, 0, pid);
            if process.is_null() {
                return Err(io::Error::last_os_error());
            }
            let process = OwnedHandle::from_raw_handle(process);
            let mapping = CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                ptr::null(),
                PAGE_READWRITE,
                0,
                size_of::<RECT>() as u32,
                ptr::null(),
            );
            if mapping.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mapping = OwnedHandle::from_raw_handle(mapping);
            let local = MapViewOfFile(mapping.as_raw_handle(), FILE_MAP_WRITE, 0, 0, 0);
            if local.Value.is_null() {
                return Err(io::Error::last_os_error());
            }
            let remote = MapViewOfFile3(
                mapping.as_raw_handle(),
                process.as_raw_handle(),
                ptr::null(),
                0,
                0,
                0,
                PAGE_READWRITE,
                ptr::null_mut(),
                0,
            );
            if remote.Value.is_null() {
                let error = io::Error::last_os_error();
                UnmapViewOfFile(local);
                return Err(error);
            }
            Ok(Self {
                list,
                process,
                local,
                remote,
            })
        }
    }

    fn center(&self, index: i32) -> Option<POINT> {
        unsafe {
            let rect = self.local.Value.cast::<RECT>();
            (&raw mut (*rect).left).write_volatile(LVIR_ICON as i32);
            // Synchronous on the icon worker so Explorer has finished using
            // the mapping before it can be reused or unmapped.
            if SendMessageW(
                self.list,
                LVM_GETITEMRECT,
                index as usize,
                self.remote.Value as isize,
            ) == 0
            {
                return None;
            }
            let rect = rect.read_volatile();
            if rect.right <= rect.left || rect.bottom <= rect.top {
                return None;
            }
            Some(POINT {
                x: rect.left + (rect.right - rect.left) / 2,
                y: rect.top + (rect.bottom - rect.top) / 2,
            })
        }
    }
}

impl Drop for IconRects {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile2(self.process.as_raw_handle(), self.remote, 0);
            UnmapViewOfFile(self.local);
        }
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // Corresponds to the successful initialization on this worker.
        unsafe { CoUninitialize() };
    }
}

struct ItemId(NonNull<ITEMIDLIST>);

impl Drop for ItemId {
    fn drop(&mut self) {
        unsafe { CoTaskMemFree(Some(self.0.as_ptr().cast())) };
    }
}

pub struct Snapshot {
    spacing: [i32; 2],
    icons: Vec<([i32; 2], u8)>,
}

impl Snapshot {
    pub fn for_monitor(&self, bounds: RECT) -> IconLayout {
        let width = (bounds.right - bounds.left).max(1) as f32;
        let height = (bounds.bottom - bounds.top).max(1) as f32;
        IconLayout {
            radius: [
                self.spacing[0] as f32 * 1.08 / width,
                self.spacing[1] as f32 * 1.08 / height,
            ],
            icons: self
                .icons
                .iter()
                .filter(|&([x, y], _)| {
                    (bounds.left..bounds.right).contains(x)
                        && (bounds.top..bounds.bottom).contains(y)
                })
                .map(|&([x, y], kind)| Icon {
                    center: [
                        (x - bounds.left) as f32 / width,
                        (y - bounds.top) as f32 / height,
                    ],
                    kind,
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_center_follows_the_image_when_a_list_item_moves() -> io::Result<()> {
        use windows_sys::Win32::UI::{
            Controls::*,
            WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP},
        };

        struct List(HWND);
        impl Drop for List {
            fn drop(&mut self) {
                unsafe { DestroyWindow(self.0) };
            }
        }

        // Exercise the common control without changing Explorer's icon layout.
        unsafe {
            let init = INITCOMMONCONTROLSEX {
                dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_LISTVIEW_CLASSES,
            };
            assert_ne!(InitCommonControlsEx(&init), 0);
            let hwnd = CreateWindowExW(
                0,
                WC_LISTVIEWW,
                ptr::null(),
                WS_POPUP | LVS_ICON,
                0,
                0,
                640,
                480,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            );
            assert!(!hwnd.is_null());
            let list = List(hwnd);
            let images = ImageList_Create(32, 32, ILC_COLOR32, 1, 1);
            assert_ne!(images, 0);
            assert_ne!(ImageList_SetImageCount(images, 1), 0);
            // The control owns its image list unless LVS_SHAREIMAGELISTS is set.
            SendMessageW(list.0, LVM_SETIMAGELIST, LVSIL_NORMAL as usize, images);
            SendMessageW(list.0, LVM_SETICONSPACING, 0, 143 | (105 << 16));
            let item = LVITEMW {
                mask: LVIF_TEXT | LVIF_IMAGE,
                pszText: w!("A label that wraps below the icon").cast_mut(),
                ..std::mem::zeroed()
            };
            assert_eq!(
                SendMessageW(list.0, LVM_INSERTITEMW, 0, &raw const item as isize),
                0
            );
            let rects = IconRects::new(list.0)?;
            let mut previous = None;
            for position in [POINT { x: 73, y: 59 }, POINT { x: 417, y: 203 }] {
                SendMessageW(
                    list.0,
                    LVM_SETITEMPOSITION32,
                    0,
                    &raw const position as isize,
                );
                let mut image = RECT {
                    left: LVIR_ICON as i32,
                    ..std::mem::zeroed()
                };
                assert_ne!(
                    SendMessageW(list.0, LVM_GETITEMRECT, 0, &raw mut image as isize),
                    0
                );
                let point = rects.center(0).expect("missing image bounds");
                let center = (point.x, point.y);
                assert_eq!(
                    center,
                    (
                        (image.left + image.right) / 2,
                        (image.top + image.bottom) / 2
                    )
                );
                assert_ne!(Some(center), previous);
                previous = Some(center);
            }
        }
        Ok(())
    }

    #[test]
    fn coordinates_are_local_even_to_a_monitor_left_of_primary() {
        let snapshot = Snapshot {
            spacing: [80, 96],
            icons: vec![([-100, 25], 2), ([100, 25], 3)],
        };
        let layout = snapshot.for_monitor(RECT {
            left: -400,
            top: 0,
            right: 0,
            bottom: 100,
        });
        assert_eq!(
            layout.icons,
            [Icon {
                center: [0.75, 0.25],
                kind: 2
            }]
        );
    }
}
