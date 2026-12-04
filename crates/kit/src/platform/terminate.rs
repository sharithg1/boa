//! AppKit's `applicationShouldTerminate:` for GPUI apps: Dock → Quit, logout
//! and restart bypass ⌘Q (and so the app's own quit prompt), and GPUI 0.3.14's
//! app delegate doesn't implement the method. [`intercept`] adds it to GPUI's
//! delegate class at run time (`class_addMethod`; it refuses if the class
//! already has one) and routes it to a handler the app installs, which
//! answers [`TerminateReply::Now`] or [`TerminateReply::Cancel`] (and then
//! asks the user its own way). The handler is called outside GPUI's updates,
//! so it must not borrow the `App`: keep what it needs in `Cell`s.
//!
//! Cancelling a logout or restart makes macOS say "`<App>` cancelled logout".
//!
//! The `unsafe` (adding the method, and the function-pointer cast it needs)
//! is confined to the macOS `hook` module below, with a scoped
//! `#[allow(unsafe_code)]` approved by the user for exactly this. GPUI is
//! pinned with `=`: re-check this module when bumping it.

/// The answer to `applicationShouldTerminate:` (`NSTerminateNow` /
/// `NSTerminateCancel`; `NSTerminateLater` isn't used: AppKit would then run
/// its loop in the modal-panel mode until a reply, which GPUI doesn't expect).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminateReply {
    /// Quit now.
    Now,
    /// Don't quit (the app asks the user instead).
    Cancel,
}

/// Routes AppKit's `applicationShouldTerminate:` to `handler` (called on the
/// main thread, outside GPUI's updates; it must not borrow the `App`). Call
/// once on the main thread after GPUI finished launching (in the `run`
/// callback). False if it couldn't be installed (logged; terminates then go
/// through unasked, as before), and always on other platforms.
pub fn intercept(handler: impl Fn() -> TerminateReply + 'static) -> bool {
    #[cfg(target_os = "macos")]
    {
        hook::install(Box::new(handler))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = handler;
        false
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod hook {
    use std::cell::RefCell;
    use std::ffi::CString;

    use objc2::encode::Encode;
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::{MainThreadMarker, sel};
    use objc2_app_kit::{NSApplication, NSApplicationTerminateReply};

    use super::TerminateReply;

    type Handler = Box<dyn Fn() -> TerminateReply>;

    thread_local! {
        /// The app's handler; AppKit calls the method on the main thread.
        static HANDLER: RefCell<Option<Handler>> = const { RefCell::new(None) };
        /// The method was added (by us) to the delegate's class.
        static ADDED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// `-(NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication *)sender`
    /// on GPUI's delegate. Without a handler (or while it is being replaced,
    /// or during thread teardown): Now, as before the hook.
    extern "C-unwind" fn should_terminate(
        _this: &AnyObject,
        _cmd: Sel,
        _sender: *mut AnyObject,
    ) -> NSApplicationTerminateReply {
        let reply = HANDLER
            .try_with(|h| {
                h.try_borrow()
                    .ok()
                    .and_then(|h| h.as_ref().map(|handler| handler()))
            })
            .ok()
            .flatten()
            .unwrap_or(TerminateReply::Now);
        tracing::info!(?reply, "applicationShouldTerminate:");
        match reply {
            TerminateReply::Now => NSApplicationTerminateReply::TerminateNow,
            TerminateReply::Cancel => NSApplicationTerminateReply::TerminateCancel,
        }
    }

    pub(super) fn install(handler: Handler) -> bool {
        let Some(mtm) = MainThreadMarker::new() else {
            tracing::warn!("quit guard: not on the main thread; Dock quits won't ask");
            return false;
        };
        let app = NSApplication::sharedApplication(mtm);
        let Some(delegate) = app.delegate() else {
            tracing::warn!("quit guard: NSApp has no delegate; Dock quits won't ask");
            return false;
        };
        HANDLER.with_borrow_mut(|h| *h = Some(handler));
        if ADDED.get() {
            return true;
        }
        let object: &AnyObject = (*delegate).as_ref();
        let class: &AnyClass = object.class();
        let name = sel!(applicationShouldTerminate:);
        if class.instance_method(name).is_some() {
            // A newer GPUI implements it: leave it alone (gpui is pinned with
            // `=`; re-check this module when bumping it).
            tracing::warn!(
                class = %class.name().to_string_lossy(),
                "quit guard: the app delegate already answers applicationShouldTerminate:; not hooked"
            );
            HANDLER.with_borrow_mut(|h| *h = None);
            return false;
        }
        // "Q@:@" on 64-bit: the return type, self, _cmd, sender.
        let Ok(types) = CString::new(format!(
            "{}{}{}{}",
            NSApplicationTerminateReply::ENCODING,
            <*mut AnyObject as Encode>::ENCODING,
            Sel::ENCODING,
            <*mut AnyObject as Encode>::ENCODING,
        )) else {
            return false;
        };
        let method: extern "C-unwind" fn(
            &AnyObject,
            Sel,
            *mut AnyObject,
        ) -> NSApplicationTerminateReply = should_terminate;
        // SAFETY: `Imp` is the untyped function-pointer type the runtime
        // stores; it is never called through this type. The runtime calls it
        // as an Objective-C method with the signature `types` describes
        // (self, _cmd, one object argument, an NSUInteger result), which is
        // exactly `should_terminate`'s ABI (`&AnyObject` and `*mut AnyObject`
        // are object pointers; `NSApplicationTerminateReply` is a
        // `#[repr(transparent)]` NSUInteger). Function pointers have the same
        // size.
        let imp = unsafe {
            std::mem::transmute::<
                extern "C-unwind" fn(
                    &AnyObject,
                    Sel,
                    *mut AnyObject,
                ) -> NSApplicationTerminateReply,
                Imp,
            >(method)
        };
        // SAFETY: `class` is a live, registered class (the class of NSApp's
        // delegate); adding a method to a registered class is allowed by the
        // runtime (it takes its own lock) and we checked it has no
        // implementation of this selector, so nothing is replaced. `types` is
        // a NUL-terminated encoding matching `imp` (above) and outlives the
        // call (the runtime copies it). We're on the main thread, where AppKit
        // would send the message.
        let added = unsafe {
            objc2::ffi::class_addMethod(
                std::ptr::from_ref(class).cast_mut(),
                name,
                imp,
                types.as_ptr(),
            )
        };
        if !added.as_bool() {
            tracing::warn!("quit guard: class_addMethod failed; Dock quits won't ask");
            HANDLER.with_borrow_mut(|h| *h = None);
            return false;
        }
        ADDED.set(true);
        tracing::debug!("quit guard: applicationShouldTerminate: installed");
        true
    }
}
