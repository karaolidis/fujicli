use std::{
    cell::OnceCell,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

use block2::RcBlock;
use objc2::{
    AllocAnyThread, MainThreadMarker, define_class, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::ProtocolObject,
};
use objc2_core_foundation::{CFRunLoop, kCFRunLoopDefaultMode};
use objc2_foundation::{NSData, NSError, NSObject, NSObjectProtocol};
use objc2_image_capture_core::{
    ICCameraDevice, ICDevice, ICDeviceBrowser, ICDeviceBrowserDelegate, ICDeviceLocationTypeMask,
    ICDeviceTypeMask,
};
use thiserror::Error;

use crate::UsbId;

const FIND_TIMEOUT: Duration = Duration::from_secs(10);
const OPEN_TIMEOUT: Duration = Duration::from_secs(15);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
/// Bounds the delay in noticing a callback that arrived on another thread.
const RUN_LOOP_SLICE: Duration = Duration::from_millis(5);

#[derive(Debug, Error)]
pub enum IccError {
    #[error("cameras can only be used from the main thread on macOS")]
    NotMainThread,

    #[error("camera did not finish to {action} within {} seconds", .timeout.as_secs())]
    Timeout {
        action: &'static str,
        timeout: Duration,
    },

    #[error("macOS did not report the camera within {} seconds", FIND_TIMEOUT.as_secs())]
    NotFound,

    #[error("camera was disconnected")]
    Disconnected,

    #[error("macOS could not {action}: {reason}")]
    Framework {
        action: &'static str,
        reason: String,
    },

    #[error(transparent)]
    Usb(#[from] rusb::Error),
}

type Result<T> = std::result::Result<T, IccError>;

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class does not implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "FujicliDeviceBrowserDelegate"]
    struct BrowserDelegate;

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for BrowserDelegate {}

    // SAFETY: The signatures match the protocol's.
    unsafe impl ICDeviceBrowserDelegate for BrowserDelegate {
        #[unsafe(method(deviceBrowser:didAddDevice:moreComing:))]
        fn did_add_device(&self, _browser: &ICDeviceBrowser, _device: &ICDevice, _more: bool) {}

        #[unsafe(method(deviceBrowser:didRemoveDevice:moreGoing:))]
        fn did_remove_device(&self, _browser: &ICDeviceBrowser, _device: &ICDevice, _more: bool) {}
    }
);

impl BrowserDelegate {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(());
        // SAFETY: NSObject's init takes no arguments and returns the object.
        unsafe { msg_send![super(this), init] }
    }
}

struct Browser {
    inner: Retained<ICDeviceBrowser>,
    /// The browser only holds a weak reference.
    _delegate: Retained<BrowserDelegate>,
}

impl Browser {
    fn start() -> Self {
        let delegate = BrowserDelegate::new();
        // SAFETY: The delegate has the required type and lives as long as the browser.
        let inner = unsafe {
            let browser = ICDeviceBrowser::new();
            browser.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            browser.setBrowsedDeviceTypeMask(ICDeviceTypeMask(
                ICDeviceTypeMask::Camera.0 | ICDeviceLocationTypeMask::Local.0,
            ));
            browser.start();
            browser
        };
        Self {
            inner,
            _delegate: delegate,
        }
    }

    fn cameras(&self) -> Vec<Retained<ICCameraDevice>> {
        // SAFETY: Called on the main thread, where the browser updates the list.
        unsafe { self.inner.devices() }
            .into_iter()
            .flat_map(|devices| devices.to_vec())
            .filter_map(|device| device.downcast::<ICCameraDevice>().ok())
            .collect()
    }
}

/// Runs `f` with the process's browser. Only the first one is told about devices, so it is kept.
fn with_browser<T>(f: impl FnOnce(&Browser) -> T) -> Result<T> {
    thread_local! {
        static BROWSER: OnceCell<Browser> = const { OnceCell::new() };
    }

    MainThreadMarker::new().ok_or(IccError::NotMainThread)?;
    Ok(BROWSER.with(|browser| f(browser.get_or_init(Browser::start))))
}

/// Runs the main run loop, which delivers the framework's callbacks, until `poll` has a value.
fn run_until<T>(timeout: Duration, mut poll: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = poll() {
            return Some(value);
        }
        if Instant::now() >= deadline {
            return None;
        }
        autoreleasepool(|_| {
            // SAFETY: The mode is a constant exported by CoreFoundation.
            let mode = unsafe { kCFRunLoopDefaultMode };
            CFRunLoop::run_in_mode(mode, RUN_LOOP_SLICE.as_secs_f64(), true);
        });
    }
}

pub struct Reply {
    pub data: Vec<u8>,
    pub response: Vec<u8>,
}

pub struct Camera(Retained<ICCameraDevice>);

impl Camera {
    pub fn find(usb_id: UsbId, serial: Option<&str>) -> Result<Self> {
        with_browser(|browser| {
            run_until(FIND_TIMEOUT, || {
                browser
                    .cameras()
                    .into_iter()
                    .map(Self)
                    .find(|camera| camera.matches(usb_id, serial))
            })
        })?
        .ok_or(IccError::NotFound)
    }

    fn matches(&self, usb_id: UsbId, serial: Option<&str>) -> bool {
        // SAFETY: Plain property reads.
        let (vendor, product, reported) = unsafe {
            (
                self.0.usbVendorID(),
                self.0.usbProductID(),
                self.0.serialNumberString(),
            )
        };
        vendor == i32::from(usb_id.vendor)
            && product == i32::from(usb_id.product)
            && serial.is_none_or(|serial| {
                reported.is_some_and(|reported| reported.to_string().eq_ignore_ascii_case(serial))
            })
    }

    pub fn open(&self) -> Result<()> {
        const ACTION: &str = "open the camera session";
        let (sender, receiver) = mpsc::channel();
        let completion = RcBlock::new(move |error: *mut NSError| {
            let _ = sender.send(describe(error));
        });
        // SAFETY: No options are passed, and the block only touches what it owns.
        unsafe {
            self.0
                .requestOpenSessionWithOptions_completion(None, &completion);
        }
        framework_result(ACTION, self.wait(ACTION, OPEN_TIMEOUT, &receiver)?)
    }

    pub fn close(&self) -> Result<()> {
        const ACTION: &str = "close the camera session";
        let (sender, receiver) = mpsc::channel();
        let completion = RcBlock::new(move |error: *mut NSError| {
            let _ = sender.send(describe(error));
        });
        // SAFETY: No options are passed, and the block only touches what it owns.
        unsafe {
            self.0
                .requestCloseSessionWithOptions_completion(None, &completion);
        }
        framework_result(ACTION, self.wait(ACTION, CLOSE_TIMEOUT, &receiver)?)
    }

    /// Sends a PTP command container and the raw bytes of its data phase, if any.
    pub fn send(&self, command: &[u8], data: &[u8], timeout: Duration) -> Result<Reply> {
        const ACTION: &str = "run the camera command";
        let command = NSData::with_bytes(command);
        let data = NSData::with_bytes(data);

        let (sender, receiver) = mpsc::channel();
        // The bindings declare the data as never null, which does not hold when there is an error.
        let completion = RcBlock::new(
            move |data: *mut NSData, response: *mut NSData, error: *mut NSError| {
                let reply = Reply {
                    data: copy(data),
                    response: copy(response),
                };
                let _ = sender.send((reply, describe(error)));
            },
        );
        // SAFETY: The argument types match the method's, and the block only touches what it owns.
        unsafe {
            let () = msg_send![
                &*self.0,
                requestSendPTPCommand: &*command,
                outData: &*data,
                completion: &*completion
            ];
        };

        let (reply, error) = self.wait(ACTION, timeout, &receiver)?;
        framework_result(ACTION, error)?;
        Ok(reply)
    }

    fn wait<T>(
        &self,
        action: &'static str,
        timeout: Duration,
        receiver: &Receiver<T>,
    ) -> Result<T> {
        with_browser(|browser| {
            run_until(timeout, || match receiver.try_recv() {
                Ok(value) => Some(Ok(value)),
                Err(TryRecvError::Empty) if browser.cameras().contains(&self.0) => None,
                Err(_) => Some(Err(IccError::Disconnected)),
            })
            .unwrap_or(Err(IccError::Timeout { action, timeout }))
        })?
    }
}

fn framework_result(action: &'static str, error: Option<String>) -> Result<()> {
    error.map_or(Ok(()), |reason| Err(IccError::Framework { action, reason }))
}

fn describe(error: *mut NSError) -> Option<String> {
    // SAFETY: The framework passes null or an error that is valid during the callback.
    unsafe { error.as_ref() }.map(|error| {
        format!(
            "{} ({} {})",
            error.localizedDescription(),
            error.domain(),
            error.code()
        )
    })
}

fn copy(data: *mut NSData) -> Vec<u8> {
    // SAFETY: The framework passes null or data that is valid during the callback.
    unsafe { data.as_ref() }.map_or_else(Vec::new, NSData::to_vec)
}
