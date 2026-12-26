//! What only UIKit can do on an iPhone and an iPad. egui draws on the main thread there,
//! which is the only one that may talk to UIKit.

use std::cell::RefCell;
use std::error::Error;
use std::ffi::CStr;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::ptr::NonNull;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use block2::RcBlock;
use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew};
use eframe::{NativeOptions, UserEvent, WgpuConfiguration, wgpu};
use egui::SafeAreaInsets;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_foundation::{
    NSArray, NSNotification, NSNotificationCenter, NSString, NSTimeZone, NSURL, NSValue,
};
use objc2_ui_kit::{
    NSValueUIGeometryExtensions, UIAlertController, UIAlertControllerStyle, UIApplication,
    UIDocumentPickerDelegate, UIDocumentPickerViewController, UIKeyboardFrameEndUserInfoKey,
    UIKeyboardWillChangeFrameNotification, UIPasteboard, UIScreen, UITraitEnvironment,
    UIUserInterfaceStyle, UIViewController, UIWindow,
};
use objc2_uniform_type_identifiers::UTTypeItem;
use parking_lot::Mutex;
use winit::event_loop::EventLoop;

use super::{Answer, run, tell};
use crate::platform::paths;

/// How much of the screen the keyboard covers, in points.
static KEYBOARD: Mutex<f32> = Mutex::new(0.0);

thread_local! {
    /// The picker that is open. UIKit does not keep whoever wants its answer.
    static CHOOSING: RefCell<Option<Retained<Choosing>>> = const { RefCell::new(None) };
}

pub fn main() -> ExitCode {
    let Err(error) = start() else { return ExitCode::SUCCESS };
    eprintln!("{error}");
    ExitCode::FAILURE
}

fn start() -> Result<(), Box<dyn Error>> {
    let certificates = write_certificates()?;
    let zone = NSTimeZone::localTimeZone().name().to_string();
    // SAFETY: the program has no other thread yet that could look at the same time.
    unsafe {
        std::env::set_var("SSL_CERT_FILE", certificates);
        // Rust would look for it in a file that programs cannot read here.
        std::env::set_var("TZ", zone);
    }
    let events = EventLoop::<UserEvent>::with_user_event().build()?;
    watch_keyboard();
    let options = NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: graphics(),
        ..Default::default()
    };
    run(events, options)
}

/// egui needs less than any graphics chip has. What eframe asks for by itself is more
/// than an iPhone 7 has, or the simulator, and then there is no window.
fn graphics() -> WgpuConfiguration {
    let setup = WgpuSetupCreateNew {
        device_descriptor: Arc::new(|adapter| wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        }),
        ..WgpuSetupCreateNew::without_display_handle()
    };
    WgpuConfiguration { wgpu_setup: WgpuSetup::CreateNew(setup), ..Default::default() }
}

/// Shows it in a window of its own, because the one of RuneDesk may not exist.
pub fn fail(reason: &str) {
    let main_thread = main_thread();
    let alert = UIAlertController::alertControllerWithTitle_message_preferredStyle(
        Some(&NSString::from_str("RuneDesk has a problem")),
        Some(&NSString::from_str(reason)),
        UIAlertControllerStyle::Alert,
        main_thread,
    );
    #[expect(deprecated)]
    let screen = UIScreen::mainScreen(main_thread).bounds();
    #[expect(deprecated)]
    let window = UIWindow::initWithFrame(UIWindow::alloc(main_thread), screen);
    let below = UIViewController::new(main_thread);
    window.setRootViewController(Some(&below));
    window.makeKeyAndVisible();
    below.presentViewController_animated_completion(&alert, false, None);
    // It stays until the person closes RuneDesk.
    std::mem::forget(window);
}

/// iOS checks certificates, but does not say which ones it trusts. A remote desktop needs
/// to know, so these are the ones that Mozilla trusts.
fn write_certificates() -> std::io::Result<PathBuf> {
    let mut text = String::new();
    for certificate in webpki_root_certs::TLS_SERVER_ROOT_CERTS {
        text.push_str("-----BEGIN CERTIFICATE-----\n");
        // Longer lines are not allowed.
        for line in STANDARD.encode(certificate).as_bytes().chunks(64) {
            text.extend(line.iter().copied().map(char::from));
            text.push('\n');
        }
        text.push_str("-----END CERTIFICATE-----\n");
    }
    let path = std::env::temp_dir().join("certificates.pem");
    fs::write(&path, text)?;
    Ok(path)
}

fn main_thread() -> MainThreadMarker {
    MainThreadMarker::new().expect("egui draws on the main thread")
}

fn window() -> Option<Retained<UIWindow>> {
    // There is one window, so it does not matter which scene it belongs to.
    #[expect(deprecated)]
    UIApplication::sharedApplication(main_thread()).windows().firstObject()
}

/// Says which part of the screen is free whenever the keyboard comes, goes or changes.
fn watch_keyboard() {
    let changed = RcBlock::new(|notification: NonNull<NSNotification>| {
        // SAFETY: it is valid for this call.
        let details = unsafe { notification.as_ref() }.userInfo();
        // SAFETY: UIKit has this name for as long as the program runs.
        let key: &AnyObject = unsafe { UIKeyboardFrameEndUserInfoKey };
        let frame = details.and_then(|details| details.objectForKey(key));
        let Some(frame) = frame.and_then(|frame| frame.downcast::<NSValue>().ok()) else { return };
        // SAFETY: this value always is a rectangle.
        let frame = unsafe { frame.CGRectValue() };
        #[expect(deprecated)]
        let screen = UIScreen::mainScreen(main_thread()).bounds();
        // On an iPad it can float, or be only a bar below a real keyboard.
        let is_docked = frame.origin.y + frame.size.height >= screen.size.height;
        let covered = if is_docked { screen.size.height - frame.origin.y } else { 0.0 };
        *KEYBOARD.lock() = covered.max(0.0) as f32;
        tell([]);
    });
    // SAFETY: UIKit posts it on the main thread, and the block holds nothing.
    let observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(UIKeyboardWillChangeFrameNotification),
            None,
            None,
            &changed,
        )
    };
    // It watches as long as the program runs.
    std::mem::forget(observer);
}

/// `known` is what stays covered without a keyboard.
pub fn edges(mut known: SafeAreaInsets, _pixels_per_point: f32) -> SafeAreaInsets {
    known.0.bottom = known.0.bottom.max(*KEYBOARD.lock());
    known
}

pub fn is_dark() -> bool {
    // The window has the look that RuneDesk gave it.
    #[expect(deprecated)]
    let traits = UIScreen::mainScreen(main_thread()).traitCollection();
    // SAFETY: it only asks.
    unsafe { traits.userInterfaceStyle() == UIUserInterfaceStyle::Dark }
}

/// Also has the keyboard and the clock look like the rest.
pub fn set_dark(is_dark: bool) {
    let style = if is_dark { UIUserInterfaceStyle::Dark } else { UIUserInterfaceStyle::Light };
    if let Some(window) = window() {
        window.setOverrideUserInterfaceStyle(style);
    }
}

/// winit does this. All that is left to say is what the keyboard may do to the text.
pub fn show_keyboard(_is_shown: bool) {
    type Answers = extern "C-unwind" fn(NonNull<AnyObject>, Sel) -> isize;
    extern "C-unwind" fn never(_: NonNull<AnyObject>, _: Sel) -> isize {
        1
    }
    extern "C-unwind" fn none(_: NonNull<AnyObject>, _: Sel) -> isize {
        0
    }
    const TYPE: &CStr = c"q@:";
    static ONCE: std::sync::Once = std::sync::Once::new();
    let Some(class) = AnyClass::get(c"WinitUIView") else { return };
    ONCE.call_once(|| {
        let traits: [(Sel, Answers); 6] = [
            (sel!(autocapitalizationType), none),
            (sel!(autocorrectionType), never),
            (sel!(spellCheckingType), never),
            (sel!(smartQuotesType), never),
            (sel!(smartDashesType), never),
            (sel!(smartInsertDeleteType), never),
        ];
        for (name, answer) in traits {
            // SAFETY: these take nothing and return an `NSInteger`, as `TYPE` says. The
            // class keeps a method that it already has.
            unsafe {
                let answer = std::mem::transmute::<Answers, Imp>(answer);
                objc2::ffi::class_addMethod(
                    std::ptr::from_ref(class).cast_mut(),
                    name,
                    answer,
                    TYPE.as_ptr(),
                );
            }
        }
    });
}

pub fn copy(text: &str) {
    // SAFETY: any text will do.
    unsafe { UIPasteboard::generalPasteboard().setString(Some(&NSString::from_str(text))) };
}

pub fn paste() -> Option<String> {
    // SAFETY: it only asks, and iOS may ask the person first.
    unsafe { UIPasteboard::generalPasteboard().string() }.map(|text| text.to_string())
}

/// Only the person can leave a program here.
pub fn leave() {}

/// The Files app shows this folder.
pub fn downloads() -> Option<PathBuf> {
    paths::home()?.parent().map(|container| container.join("Documents"))
}

pub fn choose(answer: Answer) {
    let main_thread = main_thread();
    let Some(controller) = window().and_then(|window| window.rootViewController()) else {
        return answer(None);
    };
    // SAFETY: the system has this type for as long as the program runs.
    let types = NSArray::from_slice(&[unsafe { UTTypeItem }]);
    let picker = UIDocumentPickerViewController::initForOpeningContentTypes_asCopy(
        UIDocumentPickerViewController::alloc(main_thread),
        &types,
        true,
    );
    let choosing = Choosing::new(main_thread, answer);
    picker.setDelegate(Some(ProtocolObject::from_ref(&*choosing)));
    CHOOSING.set(Some(choosing));
    controller.presentViewController_animated_completion(&picker, true, None);
}

define_class!(
    // SAFETY: `NSObject` asks nothing of those that build on it.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RuneDeskChoosing"]
    #[ivars = RefCell<Option<Answer>>]
    struct Choosing;

    unsafe impl NSObjectProtocol for Choosing {}

    unsafe impl UIDocumentPickerDelegate for Choosing {
        #[unsafe(method(documentPicker:didPickDocumentsAtURLs:))]
        fn picked(&self, _: &UIDocumentPickerViewController, urls: &NSArray<NSURL>) {
            let path = urls.firstObject().and_then(|url| url.path());
            self.answer(path.map(|path| PathBuf::from(path.to_string())));
        }

        #[unsafe(method(documentPickerWasCancelled:))]
        fn canceled(&self, _: &UIDocumentPickerViewController) {
            self.answer(None);
        }
    }
);

impl Choosing {
    fn new(main_thread: MainThreadMarker, answer: Answer) -> Retained<Self> {
        let this = Self::alloc(main_thread).set_ivars(RefCell::new(Some(answer)));
        // SAFETY: this is how every `NSObject` starts.
        unsafe { msg_send![super(this), init] }
    }

    fn answer(&self, path: Option<PathBuf>) {
        if let Some(answer) = self.ivars().take() {
            answer(path);
        }
    }
}
