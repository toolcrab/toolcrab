//! Commands that finish later (a colour pick waits for a click) answer at once with
//! `{"poll": {"command": …, "args": {…}}}`; the CLI and the MCP server ask that command again
//! until the answer has no `poll`. Generic: no command name is known here.

use std::time::Duration;

use serde_json::Value;
use toolcrab_core::Command;

/// How often a pending command is asked again.
pub const POLL_EVERY: Duration = Duration::from_millis(250);
/// How long the asking goes on before giving up.
pub const POLL_LIMIT: Duration = Duration::from_secs(120);

/// The command to ask next, when `result` is a pending answer.
fn next(result: &Value) -> Option<Command> {
    let poll = result.get("poll")?;
    let command = poll.get("command")?.as_str()?;
    let args = poll
        .get("args")
        .cloned()
        .unwrap_or(Value::Object(Default::default()));
    Some(Command::new(command, args))
}

/// Follows `first` until a final answer, running each poll with `run` and waiting with `wait`.
/// After [`POLL_LIMIT`] it gives up with `on_timeout`.
pub fn follow<E>(
    first: Value,
    run: &mut dyn FnMut(Command) -> Result<Value, E>,
    wait: &mut dyn FnMut(Duration),
    on_timeout: impl FnOnce() -> E,
) -> Result<Value, E> {
    let mut result = first;
    let mut waited = Duration::ZERO;
    while let Some(command) = next(&result) {
        if waited >= POLL_LIMIT {
            return Err(on_timeout());
        }
        wait(POLL_EVERY);
        waited += POLL_EVERY;
        result = run(command)?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pending(number: u64) -> Value {
        json!({ "pick": number, "poll": { "command": "x.status", "args": { "pick": number } } })
    }

    #[test]
    fn a_final_answer_is_returned_without_asking() {
        let mut asked = 0;
        let result = follow(
            json!({ "hex": "#000000" }),
            &mut |_| {
                asked += 1;
                Ok::<_, String>(Value::Null)
            },
            &mut |_| {},
            || "timeout".to_string(),
        );
        assert_eq!(result, Ok(json!({ "hex": "#000000" })));
        assert_eq!(asked, 0);
    }

    #[test]
    fn a_pending_answer_is_followed_with_its_command_and_args() {
        let mut answers = vec![json!({ "cancelled": true }), pending(3)];
        let mut seen = Vec::new();
        let mut waits = 0;
        let result = follow(
            pending(3),
            &mut |command| {
                seen.push((command.name.clone(), command.args.clone()));
                Ok::<_, String>(answers.pop().unwrap())
            },
            &mut |every| {
                assert_eq!(every, POLL_EVERY);
                waits += 1;
            },
            || "timeout".to_string(),
        );
        assert_eq!(result, Ok(json!({ "cancelled": true })));
        assert_eq!(
            seen,
            vec![("x.status".to_string(), json!({ "pick": 3 })); 2]
        );
        assert_eq!(waits, 2);
    }

    #[test]
    fn an_error_stops_and_the_limit_gives_up() {
        let result = follow(
            pending(1),
            &mut |_| Err("gone".to_string()),
            &mut |_| {},
            || "timeout".into(),
        );
        assert_eq!(result, Err("gone".to_string()));
        let mut asked = 0u32;
        let result = follow(
            pending(1),
            &mut |_| {
                asked += 1;
                Ok::<_, String>(pending(1))
            },
            &mut |_| {},
            || "timeout".to_string(),
        );
        assert_eq!(result, Err("timeout".to_string()));
        assert_eq!(
            asked,
            (POLL_LIMIT.as_millis() / POLL_EVERY.as_millis()) as u32
        );
    }

    #[test]
    fn a_poll_without_a_command_name_is_a_final_answer() {
        let odd = json!({ "poll": { "args": {} } });
        assert_eq!(
            follow(
                odd.clone(),
                &mut |_| Err::<Value, _>(()),
                &mut |_| {},
                || ()
            ),
            Ok(odd)
        );
    }
}
