//! Same-session request to exit normally before Setup replaces the executable.

use std::{cell::Cell, rc::Rc, time::Duration};

use gpui_kit::{component::WindowExt as _, App, Context, Window};
use windows_sys::Win32::{
    Foundation::{CloseHandle, GetLastError, ERROR_ACCESS_DENIED, HANDLE, WAIT_OBJECT_0},
    System::Threading::{CreateEventW, OpenMutexW, ResetEvent, WaitForSingleObject},
};

use crate::ui::{self, SapApp, WindowFinish};

// Keep these names in sync with packaging/SAPLoginManager.iss.
const REQUEST_EVENT: &str = r"Local\SAP Login Manager.UpgradeExit.v1";
const SETUP_MUTEX: &str = r"Local\SAP Login Manager.UpgradeExit.Setup.v1";
const SYNCHRONIZE: u32 = 0x0010_0000;

pub(crate) fn setup_is_running() -> bool {
    setup_marker_exists(SETUP_MUTEX)
}

fn setup_marker_exists(name: &str) -> bool {
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: The name is NUL-terminated. Close any handle we open immediately.
    unsafe {
        let setup = OpenMutexW(SYNCHRONIZE, 0, name.as_ptr());
        if setup.is_null() {
            // An installer launched under a different administrator may deny access.
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        CloseHandle(setup);
    }
    true
}

struct UpgradeRequest(HANDLE);

impl UpgradeRequest {
    fn create(name: &str) -> Option<Self> {
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: The name is NUL-terminated. A null security pointer uses the default ACL.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) };
        if event.is_null() {
            log::warn!("Unable to create the installer exit event");
            None
        } else {
            Some(Self(event))
        }
    }

    fn is_pending(&self, marker_name: &str) -> bool {
        // SAFETY: The event is owned by self for the duration of this call.
        if unsafe { WaitForSingleObject(self.0, 0) } != WAIT_OBJECT_0 {
            return false;
        }
        setup_marker_exists(marker_name)
    }

    fn cancel(&self) {
        // SAFETY: The event is owned by self, and was opened with full event access.
        unsafe { ResetEvent(self.0) };
    }
}

impl Drop for UpgradeRequest {
    fn drop(&mut self) {
        // SAFETY: This is the original handle returned by CreateEventW.
        unsafe { CloseHandle(self.0) };
    }
}

pub(crate) fn listen(window: &Window, cx: &Context<SapApp>) {
    let Some(request) = UpgradeRequest::create(REQUEST_EVENT).map(Rc::new) else {
        return;
    };
    let confirmation_open = Rc::new(Cell::new(false));
    cx.spawn_in(window, async move |_, window| loop {
        window
            .background_executor()
            .timer(Duration::from_millis(150))
            .await;
        // A window update leaves SapApp readable while checking the active form/import.
        if window
            .update(|window, cx| poll_request(&request, &confirmation_open, window, cx))
            .is_err()
        {
            break;
        }
    })
    .detach();
}

fn poll_request(
    request: &Rc<UpgradeRequest>,
    confirmation_open: &Rc<Cell<bool>>,
    window: &mut Window,
    cx: &mut App,
) {
    if !request.is_pending(SETUP_MUTEX) {
        if confirmation_open.replace(false) {
            window.close_dialog(cx);
        }
        return;
    }
    if window.has_active_dialog(cx) {
        return;
    }

    match ui::window_finish_state(cx) {
        WindowFinish::Busy => {}
        WindowFinish::Ready => crate::finish_window_exit(window, cx),
        WindowFinish::Unsaved(app) => {
            confirmation_open.set(true);
            crate::native_integration::show_main_window(window);
            ui::confirm_upgrade_exit(
                app,
                window,
                cx,
                {
                    let request = request.clone();
                    let confirmation_open = confirmation_open.clone();
                    move || {
                        confirmation_open.set(false);
                        request.is_pending(SETUP_MUTEX)
                    }
                },
                {
                    let request = request.clone();
                    let confirmation_open = confirmation_open.clone();
                    move |_, _| {
                        confirmation_open.set(false);
                        request.cancel();
                    }
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Threading::{CreateMutexW, OpenEventW, SetEvent};

    #[test]
    fn upgrade_request_requires_a_live_setup_and_can_be_cancelled() {
        // Use disposable names so a real manager or installer is never signaled.
        let prefix = format!("Local\\SAPLoginManager.UpgradeTest.{}", std::process::id());
        let event_name = format!("{prefix}.Event");
        let marker_name = format!("{prefix}.Setup");
        let request = UpgradeRequest::create(&event_name).expect("create isolated event");
        let event_name: Vec<u16> = event_name.encode_utf16().chain([0]).collect();
        let marker: Vec<u16> = marker_name.encode_utf16().chain([0]).collect();

        // SAFETY: Names are NUL-terminated and each successful handle is closed below.
        unsafe {
            let sender = OpenEventW(0x0010_0002, 0, event_name.as_ptr());
            assert!(!sender.is_null());
            assert!(!request.is_pending(&marker_name));
            assert_ne!(SetEvent(sender), 0);
            assert!(!request.is_pending(&marker_name));

            let setup = CreateMutexW(std::ptr::null(), 0, marker.as_ptr());
            assert!(!setup.is_null());
            assert!(request.is_pending(&marker_name));
            request.cancel();
            assert!(!request.is_pending(&marker_name));
            assert_ne!(SetEvent(sender), 0);
            assert!(request.is_pending(&marker_name));
            CloseHandle(setup);
            assert!(!request.is_pending(&marker_name));
            CloseHandle(sender);
        }
    }
}
