#[cfg(target_os = "android")]
mod android;
#[cfg(target_vendor = "apple")]
mod apple;

#[cfg(all(test, target_vendor = "apple"))]
pub(crate) use apple::test_turn;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(any(
    target_vendor = "apple",
    target_os = "android",
    target_os = "windows",
    target_os = "linux",
    all(target_arch = "wasm32", target_os = "unknown")
)))]
mod unsupported;
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod web;
#[cfg(target_os = "windows")]
mod windows;

use crate::{backend::Backend, error::SpeechError};

pub fn platform_backend() -> Result<Box<dyn Backend>, SpeechError> {
    #[cfg(target_vendor = "apple")]
    return Ok(Box::new(apple::NativeBackend));
    #[cfg(target_os = "android")]
    return Ok(Box::new(android::NativeBackend));
    #[cfg(target_os = "windows")]
    return Ok(Box::new(windows::NativeBackend));
    #[cfg(target_os = "linux")]
    return Ok(Box::new(linux::NativeBackend));
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    return Ok(Box::new(web::NativeBackend));
    #[cfg(not(any(
        target_vendor = "apple",
        target_os = "android",
        target_os = "windows",
        target_os = "linux",
        all(target_arch = "wasm32", target_os = "unknown")
    )))]
    return unsupported::no_backend();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_vendor = "apple")]
    fn this_host_gets_the_apple_backend() {
        assert!(platform_backend().is_ok());
    }

    #[test]
    #[cfg(any(
        target_vendor = "apple",
        target_os = "android",
        target_os = "windows",
        target_os = "linux",
        all(target_arch = "wasm32", target_os = "unknown")
    ))]
    fn the_host_backend_settles_without_audio() {
        use std::time::Duration;

        #[cfg(target_vendor = "apple")]
        let _turn = test_turn();

        fn run<F: std::future::Future>(future: F) -> F::Output {
            tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap()
                .block_on(future)
        }

        let backend = platform_backend().expect("this target has a backend");
        let bound = Duration::from_secs(30);
        let available = run(async { tokio::time::timeout(bound, backend.is_available()).await });
        assert!(available.is_ok(), "is_available settles");
        let init = run(async { tokio::time::timeout(bound, backend.init()).await });
        assert!(init.is_ok(), "init settles");
    }

    #[test]
    #[cfg(not(any(
        target_vendor = "apple",
        target_os = "android",
        target_os = "windows",
        target_os = "linux",
        all(target_arch = "wasm32", target_os = "unknown")
    )))]
    fn a_target_without_speech_reports_not_available() {
        use crate::error::ErrorKind;

        match platform_backend() {
            Ok(_) => panic!("this target has no speech backend"),
            Err(error) => assert_eq!(error.kind(), ErrorKind::NotAvailable),
        }
    }
}
