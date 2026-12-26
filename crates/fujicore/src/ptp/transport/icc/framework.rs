use std::{
    cell::OnceCell,
    ffi::c_void,
    ptr,
    sync::{
        OnceLock,
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    time::{Duration, Instant},
};

use block2::{IntoBlock, RcBlock};
use objc2::{
    AllocAnyThread, MainThreadMarker, define_class,
    encode::EncodeArguments,
    msg_send,
    rc::{Retained, autoreleasepool},
    runtime::ProtocolObject,
};
use objc2_core_foundation::{
    CFRetained, CFRunLoop, CFRunLoopMode, CFRunLoopSource, CFRunLoopSourceContext,
    kCFRunLoopDefaultMode,
};
use objc2_foundation::{NSData, NSError, NSObject, NSObjectProtocol};
use objc2_image_capture_core::{
    ICCameraDevice, ICDevice, ICDeviceBrowser, ICDeviceBrowserDelegate, ICDeviceLocationTypeMask,
    ICDeviceTypeMask,
};
use thiserror::Error;

use crate::UsbId;

#[derive(Debug, Error)]
pub enum IccError {
    #[error("cameras can only be used from the main thread on macOS")]
    NotMainThread,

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
    // SAFETY: `NSObject` has no subclassing requirements, and the class does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "FujicliDeviceBrowserDelegate"]
    struct BrowserDelegate;

    // SAFETY: `NSObjectProtocol` has no safety requirements.
    unsafe impl NSObjectProtocol for BrowserDelegate {}

    // SAFETY: The signatures match the protocol's.
    unsafe impl ICDeviceBrowserDelegate for BrowserDelegate {
        #[unsafe(method(deviceBrowser:didAddDevice:moreComing:))]
        fn did_add_device(&self, _browser: &ICDeviceBrowser, _device: &ICDevice, _more: bool) {
            wake();
        }

        #[unsafe(method(deviceBrowser:didRemoveDevice:moreGoing:))]
        fn did_remove_device(&self, _browser: &ICDeviceBrowser, _device: &ICDevice, _more: bool) {
            wake();
        }
    }
);

impl BrowserDelegate {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(());
        // SAFETY: `init` takes no arguments and returns the object.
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
        // SAFETY: `delegate` lives as long as the browser.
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
        // SAFETY: The browser updates the list on the main thread, which this is.
        unsafe { self.inner.devices() }
            .into_iter()
            .flat_map(|devices| devices.to_vec())
            .filter_map(|device| device.downcast::<ICCameraDevice>().ok())
            .collect()
    }
}

/// Only the first browser in a process is told about devices, so it is kept.
fn with_browser<T>(f: impl FnOnce(&Browser) -> T) -> Result<T> {
    thread_local! {
        static BROWSER: OnceCell<Browser> = const { OnceCell::new() };
    }

    MainThreadMarker::new().ok_or(IccError::NotMainThread)?;
    Ok(BROWSER.with(|browser| f(browser.get_or_init(Browser::start))))
}

/// Runs the main run loop until `poll` returns a value.
fn run_until<T>(deadline: Option<Instant>, mut poll: impl FnMut() -> Option<T>) -> T {
    loop {
        let value = autoreleasepool(|_| {
            let value = poll();
            if value.is_none() {
                let seconds = deadline.map_or(f64::MAX, |deadline| {
                    deadline
                        .saturating_duration_since(Instant::now())
                        .as_secs_f64()
                });
                CFRunLoop::run_in_mode(default_mode(), seconds, true);
            }
            value
        });
        if let Some(value) = value {
            return value;
        }
    }
}

fn default_mode() -> Option<&'static CFRunLoopMode> {
    // SAFETY: The mode is a constant exported by CoreFoundation.
    unsafe { kCFRunLoopDefaultMode }
}

/// A source on the main run loop that only ends the run that handles it.
struct Waker(CFRetained<CFRunLoopSource>);

#[allow(clippy::non_send_fields_in_send_ty)]
// SAFETY: `CFRunLoopSourceSignal` can be called from any thread, and the source is never dropped.
unsafe impl Send for Waker {}
// SAFETY: See above.
unsafe impl Sync for Waker {}

impl Waker {
    fn new() -> Option<Self> {
        const extern "C-unwind" fn perform(_info: *mut c_void) {}

        let mut context = CFRunLoopSourceContext {
            version: 0,
            info: ptr::null_mut(),
            retain: None,
            release: None,
            copyDescription: None,
            equal: None,
            hash: None,
            schedule: None,
            cancel: None,
            perform: Some(perform),
        };
        // SAFETY: `context` is valid during the call, which copies it.
        let source = unsafe { CFRunLoopSource::new(None, 0, &raw mut context) }?;
        CFRunLoop::main()?.add_source(Some(&source), default_mode());
        Some(Self(source))
    }
}

/// Makes `run_until` poll again, even if it has not started yet.
fn wake() {
    static WAKER: OnceLock<Option<Waker>> = OnceLock::new();

    if let Some(waker) = WAKER.get_or_init(Waker::new) {
        waker.0.signal();
        if let Some(run_loop) = CFRunLoop::main() {
            run_loop.wake_up();
        }
    }
}

/// The framework runs completion handlers on its own queues.
fn completion<'f, A, F>(handler: F) -> RcBlock<F::Dyn>
where
    A: EncodeArguments,
    F: IntoBlock<'f, A, ()> + Send,
{
    RcBlock::new(handler)
}

/// Hands `value` to the main thread from a completion handler.
fn deliver<T>(sender: &Sender<T>, value: T) {
    let _ = sender.send(value);
    wake();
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

pub struct Reply {
    pub data: Vec<u8>,
    pub response: Vec<u8>,
    /// The framework's error, which can come with a response from the camera.
    pub error: Option<IccError>,
}

pub struct CameraDevice(Retained<ICCameraDevice>);

impl CameraDevice {
    /// Waits up to `timeout` for `pick` to choose a camera.
    pub fn find(
        timeout: Duration,
        mut pick: impl FnMut(Vec<Self>) -> Option<Self>,
    ) -> Result<Option<Self>> {
        let deadline = Instant::now() + timeout;
        with_browser(|browser| {
            run_until(Some(deadline), || {
                pick(browser.cameras().into_iter().map(Self).collect())
                    .map(Some)
                    .or_else(|| (Instant::now() >= deadline).then_some(None))
            })
        })
    }

    /// The app's permission to control cameras.
    pub fn authorization() -> Result<String> {
        // SAFETY: The property read has no requirements.
        with_browser(|browser| unsafe { browser.inner.controlAuthorizationStatus() }.to_string())
    }

    /// The USB ID, which is `0000:0000` for a camera that is not on USB.
    #[must_use]
    pub fn usb_id(&self) -> UsbId {
        // SAFETY: The property reads have no requirements.
        let (vendor, product) = unsafe { (self.0.usbVendorID(), self.0.usbProductID()) };
        UsbId {
            vendor: vendor.try_into().unwrap_or_default(),
            product: product.try_into().unwrap_or_default(),
        }
    }

    #[must_use]
    pub fn serial(&self) -> Option<String> {
        // SAFETY: The property read has no requirements.
        unsafe { self.0.serialNumberString() }.map(|serial| serial.to_string())
    }

    #[must_use]
    pub fn location_id(&self) -> u32 {
        // SAFETY: The property read has no requirements.
        unsafe { self.0.usbLocationID() }.cast_unsigned()
    }

    pub fn open(&self) -> Result<()> {
        const ACTION: &str = "open the camera session";
        let (sender, receiver) = mpsc::channel();
        let completion = completion(move |error: *mut NSError| deliver(&sender, describe(error)));
        // SAFETY: No options are passed.
        unsafe {
            self.0
                .requestOpenSessionWithOptions_completion(None, &completion);
        }
        framework_result(ACTION, self.wait(&receiver)?)
    }

    pub fn close(&self) -> Result<()> {
        const ACTION: &str = "close the camera session";
        let (sender, receiver) = mpsc::channel();
        let completion = completion(move |error: *mut NSError| deliver(&sender, describe(error)));
        // SAFETY: No options are passed.
        unsafe {
            self.0
                .requestCloseSessionWithOptions_completion(None, &completion);
        }
        framework_result(ACTION, self.wait(&receiver)?)
    }

    pub fn send(&self, command: &[u8], data: Option<&[u8]>) -> Result<Reply> {
        const ACTION: &str = "run the camera command";
        let command = NSData::with_bytes(command);
        let data = data.map(NSData::with_bytes);

        let (sender, receiver) = mpsc::channel();
        // The bindings declare the data as never null, which does not hold when there is an error.
        let completion = completion(
            move |data: *mut NSData, response: *mut NSData, error: *mut NSError| {
                deliver(&sender, (copy(data), copy(response), describe(error)));
            },
        );
        // SAFETY: The argument types match the method's.
        unsafe {
            let () = msg_send![
                &*self.0,
                requestSendPTPCommand: &*command,
                outData: data.as_deref(),
                completion: &*completion
            ];
        };

        let (data, response, error) = self.wait(&receiver)?;
        Ok(Reply {
            data,
            response,
            error: framework_result(ACTION, error).err(),
        })
    }

    /// Waits for a completion handler, or for the camera to go away.
    fn wait<T>(&self, receiver: &Receiver<T>) -> Result<T> {
        with_browser(|browser| {
            run_until(None, || match receiver.try_recv() {
                Ok(value) => Some(Ok(value)),
                Err(TryRecvError::Empty) if browser.cameras().contains(&self.0) => None,
                Err(_) => Some(Err(IccError::Disconnected)),
            })
        })?
    }
}
