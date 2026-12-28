//! Same-session request to exit normally before Setup replaces the executable.

use std::{cell::Cell, ffi::c_void, ptr, rc::Rc, time::Duration};

use async_channel::{Receiver, Sender};
use gpui_kit::{component::WindowExt as _, App, Context, Task, Window};
use windows_sys::Win32::{
    Foundation::{CloseHandle, GetLastError, ERROR_ACCESS_DENIED, HANDLE, WAIT_OBJECT_0},
    System::Threading::{
        CloseThreadpoolWait, CreateEventW, CreateThreadpoolWait, OpenMutexW, ResetEvent,
        SetThreadpoolWait, WaitForSingleObject, WaitForThreadpoolWaitCallbacks,
        PTP_CALLBACK_INSTANCE, PTP_WAIT,
    },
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

    fn is_signaled(&self) -> bool {
        // SAFETY: The event is owned by self for the duration of this call.
        unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }

    fn is_pending(&self, marker_name: &str) -> bool {
        self.is_signaled() && setup_marker_exists(marker_name) && self.is_signaled()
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

struct UpgradeWait {
    wait: PTP_WAIT,
    request: Rc<UpgradeRequest>,
    changed: Receiver<()>,
    // Stable address for the threadpool callback. Drop joins callbacks before freeing it.
    _notify: Box<Sender<()>>,
}

impl UpgradeWait {
    fn new(request: Rc<UpgradeRequest>) -> Option<Self> {
        let (notify, changed) = async_channel::bounded(1);
        let mut notify = Box::new(notify);
        // SAFETY: Callback context remains alive until the wait is disarmed and drained.
        let wait = unsafe {
            CreateThreadpoolWait(
                Some(notify_upgrade),
                ptr::from_mut(&mut *notify).cast(),
                ptr::null(),
            )
        };
        if wait == 0 {
            log::warn!("Unable to wait for the installer exit event; using timed checks");
            return None;
        }
        Some(Self {
            wait,
            request,
            changed,
            _notify: notify,
        })
    }

    fn arm(&self) {
        // SAFETY: Both handles remain valid for the wait, including cancellation of the task.
        // A manual-reset event set between the last check and registration is still signaled.
        // Windows dispatches the callback once per registration, even while the event stays set.
        unsafe { SetThreadpoolWait(self.wait, self.request.0, ptr::null()) };
    }

    async fn wait_for_request(&self) {
        self.arm();
        let _ = self.changed.recv().await;
    }
}

impl Drop for UpgradeWait {
    fn drop(&mut self) {
        // SAFETY: Disarm before draining. The callback only enqueues a nonblocking notification,
        // so waiting here never depends on GPUI or a live receiver.
        unsafe {
            SetThreadpoolWait(self.wait, ptr::null_mut(), ptr::null());
            WaitForThreadpoolWaitCallbacks(self.wait, 1);
            CloseThreadpoolWait(self.wait);
        }
    }
}

unsafe extern "system" fn notify_upgrade(
    _: PTP_CALLBACK_INSTANCE,
    context: *mut c_void,
    _: PTP_WAIT,
    _: u32,
) {
    // SAFETY: The owning wait drains this callback before freeing the channel sender.
    let sender = unsafe { &*context.cast::<Sender<()>>() };
    let _ = sender.try_send(());
}

pub(crate) fn listen(window: &Window, cx: &Context<SapApp>) -> Option<Task<()>> {
    let request = Rc::new(UpgradeRequest::create(REQUEST_EVENT)?);
    let wait = UpgradeWait::new(request.clone());
    let confirmation_open = Rc::new(Cell::new(false));
    Some(cx.spawn_in(window, async move |_, window| {
        loop {
            // A window update leaves SapApp readable while checking the active form/import.
            let action =
                window.update(|window, cx| check_request(&request, &confirmation_open, window, cx));
            match action {
                Ok(WaitAction::Idle) => match &wait {
                    Some(wait) => wait.wait_for_request().await,
                    None => {
                        window
                            .background_executor()
                            .timer(Duration::from_millis(150))
                            .await
                    }
                },
                Ok(WaitAction::Pending) => {
                    window
                        .background_executor()
                        .timer(Duration::from_millis(150))
                        .await;
                }
                Ok(WaitAction::MarkerMissing) => {
                    // A crashed installer may leave the shared event set. A later installer
                    // can reuse it, so check for a new marker without resetting its event.
                    window
                        .background_executor()
                        .timer(Duration::from_secs(1))
                        .await;
                }
                Ok(WaitAction::Exit) | Err(_) => break,
            }
        }
    }))
}

enum WaitAction {
    Idle,
    Pending,
    MarkerMissing,
    Exit,
}

fn check_request(
    request: &Rc<UpgradeRequest>,
    confirmation_open: &Rc<Cell<bool>>,
    window: &mut Window,
    cx: &mut App,
) -> WaitAction {
    if crate::exit_started(cx) {
        return WaitAction::Exit;
    }
    let signaled = request.is_signaled();
    if !signaled || !setup_marker_exists(SETUP_MUTEX) || !request.is_signaled() {
        if confirmation_open.replace(false) {
            window.close_dialog(cx);
        }
        return if signaled && request.is_signaled() {
            WaitAction::MarkerMissing
        } else {
            WaitAction::Idle
        };
    }
    if window.has_active_dialog(cx) {
        return WaitAction::Pending;
    }

    match ui::window_finish_state(cx) {
        WindowFinish::Busy => {}
        WindowFinish::Ready => {
            crate::finish_window_exit(window, cx);
            return WaitAction::Exit;
        }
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
    WaitAction::Pending
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use windows_sys::Win32::System::Threading::{CreateMutexW, OpenEventW, SetEvent};

    #[test]
    fn upgrade_wait_delivers_existing_and_subsequent_signals() {
        let name = format!(
            r"Local\SAPLoginManager.UpgradeWaitTest.{}",
            std::process::id()
        );
        let request = Rc::new(UpgradeRequest::create(&name).expect("create isolated event"));
        let wait = UpgradeWait::new(request.clone()).expect("create threadpool wait");
        let expect_signal = || {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                if wait.changed.try_recv().is_ok() {
                    break;
                }
                assert!(Instant::now() < deadline, "threadpool wait did not signal");
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        assert!(!request.is_signaled());
        // SAFETY: The isolated event remains valid while request is held.
        assert_ne!(unsafe { SetEvent(request.0) }, 0);
        wait.arm();
        expect_signal();
        assert!(
            request.is_signaled(),
            "the wait must not consume the shared event"
        );

        request.cancel();
        wait.arm();
        assert!(wait.changed.try_recv().is_err());
        // SAFETY: The isolated event remains valid while request is held.
        assert_ne!(unsafe { SetEvent(request.0) }, 0);
        expect_signal();
    }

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
