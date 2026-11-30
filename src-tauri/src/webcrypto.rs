//! The WebCrypto master key for this app's web views, kept in the data dir instead of the
//! login keychain.
//!
//! Sites in the built-in browser (ChatGPT, Google, …) store CryptoKeys in IndexedDB, and WebKit
//! wraps them with a per-app master key. By default it keeps that key in the login keychain,
//! and a self-signed app without a Team ID is trusted there per code hash: every new build
//! asked for the login password again. WebKit first asks the navigation delegate
//! (`_webCryptoMasterKeyForWebView:`, the private hook Safari uses); answering it keeps the key
//! out of the keychain. The method is added to NSObject because wry defines its delegate class
//! itself; only WebKit sends this selector. It must be in place before the first web view
//! gets its delegate (WebKit checks once, when the delegate is set).

use objc2::ffi::class_addMethod;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::sel;
use objc2_foundation::NSData;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// WebKit's master key size (AES-128 key wrap).
const KEY_BYTES: usize = 16;
const FILE: &str = "webcrypto.key";

static KEY: OnceLock<Vec<u8>> = OnceLock::new();

/// Load (or create, 0600) the key in `data_dir` and answer WebKit with it from now on.
pub fn install(data_dir: &Path) {
    match load_or_create(&data_dir.join(FILE)) {
        Ok(k) => {
            let _ = KEY.set(k);
        }
        Err(e) => {
            // Falling back to WebKit's own keychain item: it still works, it just asks.
            eprintln!("webcrypto key: {e}");
            return;
        }
    }
    let Some(cls) = AnyClass::get(c"NSObject") else { return };
    // SAFETY: the signature matches the encoding: returns an object (NSData *), takes self,
    // _cmd and one object (WKWebView *).
    unsafe {
        let imp: Imp = std::mem::transmute(master_key as unsafe extern "C-unwind" fn(_, _, _) -> _);
        class_addMethod(
            cls as *const AnyClass as *mut AnyClass,
            sel!(_webCryptoMasterKeyForWebView:),
            imp,
            c"@@:@".as_ptr(),
        );
    }
}

unsafe extern "C-unwind" fn master_key(_this: *mut AnyObject, _cmd: Sel, _web_view: *mut AnyObject) -> *mut NSData {
    let Some(k) = KEY.get() else { return std::ptr::null_mut() };
    // An autoreleased NSData, as a plain getter returns.
    Retained::autorelease_return(NSData::with_bytes(k))
}

fn load_or_create(path: &PathBuf) -> std::io::Result<Vec<u8>> {
    if let Ok(k) = std::fs::read(path) {
        if k.len() == KEY_BYTES {
            return Ok(k);
        }
    }
    let mut k = vec![0u8; KEY_BYTES];
    getrandom(&mut k)?;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    f.write_all(&k)?;
    Ok(k)
}

fn getrandom(buf: &mut [u8]) -> std::io::Result<()> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")?.read_exact(buf)
}
