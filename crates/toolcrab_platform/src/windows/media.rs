//! The media keys and the per-app play button through the system's media sessions
//! (`GlobalSystemMediaTransportControlsSessionManager`). Every WinRT call runs on the thread
//! `toolcrab-media`, in the MTA, where its async results are awaited by blocking; a caller
//! waits within `media::BUDGET` (`LIST_BUDGET` for the list). A session call (or the session
//! manager's request) that does not end in time (a frozen player) is cancelled, so the thread is
//! free for the next one, and one is not started with too little time left. A key that no
//! session takes goes out as the media key itself (`SendInput`).

use std::collections::HashMap;
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant};

use ::windows::ApplicationModel::AppInfo;
use ::windows::Media::Control::{
    GlobalSystemMediaTransportControlsSession as Session,
    GlobalSystemMediaTransportControlsSessionManager as Manager,
};
use ::windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use ::windows::core::{Error, HSTRING, RuntimeType};
use ::windows_future::IAsyncOperation;

use super::media_names::{self, SessionAnswer, SessionCall};
use crate::media::{BUDGET, LIST_BUDGET};
use crate::{MediaKey, MediaKeyError, MediaPlayer, PlayerCommand, Support, Unsupported};

/// Always there, but never in a test build (this crate's tests or feature `test-support`), so
/// no test talks to the user's players or presses a media key.
pub(crate) fn support() -> Support {
    if cfg!(any(test, feature = "test-support")) {
        Support::Absent
    } else {
        Support::Available
    }
}

pub(crate) fn send_media_key(key: MediaKey) -> Result<(), MediaKeyError> {
    if !crate::capabilities().media_keys.usable() {
        return Err(unsupported("the media keys"));
    }
    let answer = on_thread(BUDGET, move |sessions, by| sessions.press(key, by))
        .unwrap_or(SessionAnswer::NoAnswer);
    match answer {
        SessionAnswer::Took => Ok(()),
        answer if media_names::posts_key(answer) => {
            super::paste::send_strokes(&media_names::key_strokes(key), "the media key")
                .map_err(|error| MediaKeyError::Failed(format!("{error:#}")))
        }
        _ => Err(late()),
    }
}

pub(crate) fn media_players() -> Result<Vec<MediaPlayer>, MediaKeyError> {
    if !crate::capabilities().per_app_playback.usable() {
        return Err(unsupported("commanding one media player"));
    }
    on_thread(LIST_BUDGET, |sessions, by| sessions.list(by)).unwrap_or_else(|| Err(late()))
}

pub(crate) fn command_player(id: &str, command: PlayerCommand) -> Result<(), MediaKeyError> {
    if !crate::capabilities().per_app_playback.usable() {
        return Err(unsupported("commanding one media player"));
    }
    let id = id.to_string();
    on_thread(BUDGET, move |sessions, by| {
        sessions.command(&id, command, by)
    })
    .unwrap_or_else(|| Err(late()))
}

fn unsupported(what: &'static str) -> MediaKeyError {
    MediaKeyError::Failed(Unsupported(what).to_string())
}

fn late() -> MediaKeyError {
    MediaKeyError::Failed("the media sessions did not answer in time".into())
}

fn failed(what: &str, error: Error) -> MediaKeyError {
    MediaKeyError::Failed(format!("{what}: {error}"))
}

/// Gets the request's deadline.
type Job = Box<dyn FnOnce(&mut Sessions, Instant) + Send>;

struct Request {
    deadline: Instant,
    job: Job,
}

/// Runs `work` on the media thread, with the time its answer is due; `None` without an answer
/// within `budget`. A request still queued at its deadline is dropped unrun, so a key never
/// acts after its caller gave up.
fn on_thread<T: Send + 'static>(
    budget: Duration,
    work: impl FnOnce(&mut Sessions, Instant) -> T + Send + 'static,
) -> Option<T> {
    static QUEUE: OnceLock<Option<mpsc::Sender<Request>>> = OnceLock::new();
    let queue = QUEUE
        .get_or_init(|| {
            let (queue, requests) = mpsc::channel::<Request>();
            std::thread::Builder::new()
                .name("toolcrab-media".into())
                .spawn(move || serve(&requests))
                .ok()?;
            Some(queue)
        })
        .as_ref()?;
    let (answer, answered) = mpsc::sync_channel(1);
    let job: Job = Box::new(move |sessions, by| {
        let _ = answer.send(work(sessions, by));
    });
    let deadline = Instant::now() + budget;
    queue.send(Request { deadline, job }).ok()?;
    answered.recv_timeout(budget).ok()
}

fn serve(requests: &mpsc::Receiver<Request>) {
    // SAFETY: joins this thread, which lives as long as the process, to the MTA once; a failure
    // shows as the failing WinRT calls.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let mut sessions = Sessions::default();
    for request in requests {
        if Instant::now() < request.deadline {
            (request.job)(&mut sessions, request.deadline);
        }
    }
}

/// The media thread's state.
#[derive(Default)]
struct Sessions {
    manager: Option<Manager>,
    /// Each AppUserModelID's display name (`None`: Windows names none), asked once.
    names: HashMap<String, Option<String>>,
}

impl Sessions {
    fn manager(&mut self, by: Instant) -> Result<Manager, MediaKeyError> {
        if let Some(manager) = &self.manager {
            return Ok(manager.clone());
        }
        let deadline = media_names::call_deadline(Instant::now(), by).ok_or_else(late)?;
        let manager = Manager::RequestAsync()
            .and_then(|request| await_by(request, deadline))
            .map_err(|error| failed("the media sessions are not reachable", error))?
            .ok_or_else(late)?;
        self.manager = Some(manager.clone());
        Ok(manager)
    }

    fn all(&mut self, by: Instant) -> Result<Vec<Session>, MediaKeyError> {
        let sessions = self
            .manager(by)?
            .GetSessions()
            .map_err(|error| failed("the media sessions were not listed", error))?;
        let count = sessions.Size().unwrap_or(0);
        Ok((0..count)
            .filter_map(|index| sessions.GetAt(index).ok())
            .collect())
    }

    fn press(&mut self, key: MediaKey, by: Instant) -> SessionAnswer {
        let Ok(manager) = self.manager(by) else {
            return SessionAnswer::Unreachable;
        };
        match manager.GetCurrentSession() {
            Ok(session) => match call(&session, media_names::key_call(key), by) {
                Ok(Called::Answered(true)) => SessionAnswer::Took,
                Ok(Called::Answered(false)) => SessionAnswer::Refused,
                Ok(Called::Late) => SessionAnswer::Late,
                Ok(Called::NotStarted) => SessionAnswer::NoTime,
                Err(_) => SessionAnswer::Unreachable,
            },
            // A null session comes back as an error without a failure code.
            Err(error) if error.code().is_ok() => SessionAnswer::NoSession,
            Err(_) => SessionAnswer::Unreachable,
        }
    }

    fn list(&mut self, by: Instant) -> Result<Vec<MediaPlayer>, MediaKeyError> {
        let mut players = Vec::new();
        for session in self.all(by)? {
            let Ok(aumid) = session.SourceAppUserModelId() else {
                continue;
            };
            let aumid = aumid.to_string_lossy();
            let status = session
                .GetPlaybackInfo()
                .and_then(|info| info.PlaybackStatus())
                .map_or(-1, |status| status.0);
            let name = self.display_name(&aumid);
            players.extend(media_names::media_player(&aumid, status, name.as_deref()));
        }
        Ok(players)
    }

    fn command(
        &mut self,
        id: &str,
        command: PlayerCommand,
        by: Instant,
    ) -> Result<(), MediaKeyError> {
        let session = self
            .all(by)?
            .into_iter()
            .find(|session| {
                session
                    .SourceAppUserModelId()
                    .is_ok_and(|aumid| aumid == id)
            })
            .ok_or(MediaKeyError::NoPlayer)?;
        let name = media_names::player_name(id).unwrap_or(id);
        match call(&session, media_names::command_call(command), by) {
            Ok(Called::Answered(true)) => Ok(()),
            Ok(Called::Answered(false)) => Err(MediaKeyError::Failed(format!(
                "{name} did not take the command"
            ))),
            Ok(Called::Late | Called::NotStarted) => Err(MediaKeyError::Failed(format!(
                "{name} did not answer in time"
            ))),
            Err(error) => Err(failed(name, error)),
        }
    }

    fn display_name(&mut self, aumid: &str) -> Option<String> {
        self.names
            .entry(aumid.to_string())
            .or_insert_with(|| {
                AppInfo::GetFromAppUserModelId(&HSTRING::from(aumid))
                    .and_then(|app| app.DisplayInfo())
                    .and_then(|info| info.DisplayName())
                    .ok()
                    .map(|name| name.to_string_lossy())
            })
            .clone()
    }
}

/// How a session call ended.
enum Called {
    /// Whether the session took it.
    Answered(bool),
    /// No answer by its `media_names::call_deadline`; the call was cancelled.
    Late,
    /// Too little time was left: the call was not started.
    NotStarted,
}

fn call(session: &Session, call: SessionCall, by: Instant) -> ::windows::core::Result<Called> {
    let Some(deadline) = media_names::call_deadline(Instant::now(), by) else {
        return Ok(Called::NotStarted);
    };
    let operation = match call {
        SessionCall::Play => session.TryPlayAsync(),
        SessionCall::Pause => session.TryPauseAsync(),
        SessionCall::TogglePlayPause => session.TryTogglePlayPauseAsync(),
        SessionCall::SkipNext => session.TrySkipNextAsync(),
        SessionCall::SkipPrevious => session.TrySkipPreviousAsync(),
    }?;
    Ok(await_by(operation, deadline)?.map_or(Called::Late, Called::Answered))
}

/// The result of the started `operation`, or `None` (after cancelling it) when it does not end
/// by `deadline` (`media_names::running_wait`).
fn await_by<T: RuntimeType + Send + 'static>(
    operation: IAsyncOperation<T>,
    deadline: Instant,
) -> ::windows::core::Result<Option<T>> {
    let (done, result) = mpsc::sync_channel(1);
    operation.when(move |answer| {
        let _ = done.send(answer);
    })?;
    let answer = result
        .recv_timeout(media_names::running_wait(Instant::now(), deadline))
        .ok();
    match answer {
        Some(answer) => answer.map(Some),
        None => {
            let _ = operation.Cancel();
            Ok(None)
        }
    }
}
