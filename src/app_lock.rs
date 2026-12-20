use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_foundation::{NSError, NSString};
use objc2_local_authentication::{LAContext, LAPolicy};
use std::sync::mpsc;

/// Shown by macOS after the app name, as in “Dasypus is trying to …”.
pub const UNLOCK_REASON: &str = "unlock Dasypus";

/// Asks macOS to confirm the person at the Mac with Touch ID, an Apple
/// Watch, or the login password, and waits for the answer. Gives no rights.
pub fn unlock(reason: &str) -> Result<(), String> {
    // SAFETY: LAContext has no preconditions for creation.
    let context = unsafe { LAContext::new() };
    let (sender, receiver) = mpsc::channel();
    let reply = RcBlock::new(move |success: Bool, error: *mut NSError| {
        // SAFETY: macOS passes a valid NSError or null for the duration of the call.
        let error = unsafe { error.as_ref() };
        let _ = sender.send(answer(
            success.as_bool(),
            error.map(|error| error.localizedDescription().to_string()),
        ));
    });
    // SAFETY: the policy is a defined LAPolicy, and the reply block is
    // retained by LocalAuthentication until it has been called.
    unsafe {
        context.evaluatePolicy_localizedReason_reply(
            LAPolicy::DeviceOwnerAuthentication,
            &NSString::from_str(reason),
            &reply,
        );
    }
    receiver
        .recv()
        .map_err(|_| "macOS gave no answer, so Dasypus stays locked.".to_string())?
}

fn answer(success: bool, error: Option<String>) -> Result<(), String> {
    if success {
        return Ok(());
    }
    Err(format!(
        "Dasypus stays locked: {}",
        error.unwrap_or_else(|| "macOS did not confirm it is you.".to_string())
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_confirmed_answer_unlocks() {
        assert_eq!(answer(true, None), Ok(()));
        assert_eq!(
            answer(false, Some("Canceled by user.".to_string())),
            Err("Dasypus stays locked: Canceled by user.".to_string())
        );
        assert_eq!(
            answer(false, None),
            Err("Dasypus stays locked: macOS did not confirm it is you.".to_string())
        );
    }

    #[test]
    #[ignore]
    /// Shows the real Touch ID or password prompt and needs a person:
    /// `cargo test -- --ignored the_real_prompt`.
    fn the_real_prompt_unlocks_after_touch_id_or_the_password() {
        assert_eq!(unlock(UNLOCK_REASON), Ok(()));
    }
}
