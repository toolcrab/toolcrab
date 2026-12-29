//! Why something failed and what to do, in the user's language: one sentence for each shared
//! [`Cause`], for every module that has no more exact one.

use toolcrab_core::fault::Cause;

use crate::i18n::text_in;
use crate::key;

/// Why something failed and what to do, in the user's language. It is written to follow a lead-in
/// and a colon ("Could not delete the files: %{reason}") and ends with a full stop.
///
/// Decision record: `docs/adr/0140-failures-say-why-in-the-apps-language.md`.
pub fn reason(cause: Cause) -> String {
    reason_in(&crate::i18n::locale(), cause)
}

/// [`reason`] in the language `locale`.
pub fn reason_in(locale: &str, cause: Cause) -> String {
    let key = match cause {
        Cause::NoPermission => key!("ui.failure.no_permission"),
        Cause::DiskFull => key!("ui.failure.disk_full"),
        Cause::FileGone => key!("ui.failure.file_gone"),
        Cause::Busy => key!("ui.failure.busy"),
        Cause::TimedOut => key!("ui.failure.timed_out"),
        Cause::Other => key!("ui.failure.unexpected"),
    };
    text_in(locale, key, &[])
}

#[cfg(test)]
mod tests {
    use toolcrab_fetch::set::{DownloadFailure, FailureCause};

    use super::*;
    use crate::i18n::LANGUAGES;
    use crate::model_block::{delete_failed, failure_reason};

    #[test]
    fn each_cause_has_its_english_sentence() {
        let sentences = [
            "Toolcrab is not allowed to do this. Check the permissions, then try again.",
            "the disk is full. Free some space, then try again.",
            "a file or folder was not found. Check that it is still there, then try again.",
            "a file is in use by another program. Close that program, then try again.",
            "it took too long. Try again.",
            "something unexpected went wrong. Try again; the log says why.",
        ];
        assert_eq!(Cause::ALL.map(|cause| reason_in("en", cause)), sentences);
        assert_eq!(Cause::ALL.map(reason), sentences);
    }

    #[test]
    fn each_cause_has_a_sentence_of_its_own_in_each_language() {
        for language in LANGUAGES {
            let code = language.code;
            let texts = Cause::ALL.map(|cause| reason_in(code, cause));
            for (n, (cause, text)) in Cause::ALL.into_iter().zip(&texts).enumerate() {
                assert!(!text.trim().is_empty(), "{code}: {cause:?} is empty");
                assert_eq!(text.trim(), text, "{code}: {cause:?} has outer spaces");
                assert!(text.ends_with(['.', '。']), "{code}: {text}");
                assert!(!text.contains("%{"), "{code}: {text}");
                assert!(!text.contains("ui.failure"), "{code}: {text}");
                assert!(!text.contains("os error"), "{code}: {text}");
                assert!(!texts[..n].contains(text), "{code}: {text} twice");
                assert!(
                    code == "en" || *text != reason_in("en", cause),
                    "{text} untranslated in {code}"
                );
            }
        }
    }

    #[test]
    fn a_download_says_the_shared_sentence_for_a_shared_cause() {
        for (download, shared) in [
            (FailureCause::DiskFull, Cause::DiskFull),
            (FailureCause::Unexpected, Cause::Other),
        ] {
            let failure = DownloadFailure {
                cause: download,
                detail: "raw: os error 28".into(),
            };
            assert_eq!(failure_reason(&failure), reason(shared));
            assert!(delete_failed(download).ends_with(&reason(shared)));
        }
    }
}
