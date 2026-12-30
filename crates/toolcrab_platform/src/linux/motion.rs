//! Reduce motion from the portal's Settings: `org.freedesktop.appearance reduced-motion`, else
//! GNOME's `enable-animations`, else KDE's `AnimationDurationFactor`. The rule and the cache are
//! plain Rust, tested on every OS; the bus is read on a worker so a render never waits for it.

use std::time::{Duration, Instant};

/// How long a read value is used before a worker reads it again.
pub const MOTION_CHECK: Duration = Duration::from_secs(10);

/// A portal setting's value, as far as the rule needs it.
#[derive(Debug, Clone, PartialEq)]
pub enum Setting {
    Bool(bool),
    Int(i64),
    Double(f64),
    Str(String),
    /// A value in a variant (`v` in `v`), as the old `Read` method returns it.
    Variant(Box<Setting>),
    Other,
}

impl Setting {
    fn unwrapped(&self) -> &Setting {
        match self {
            Setting::Variant(inner) => inner.unwrapped(),
            other => other,
        }
    }
}

/// The settings that tell, in the order they are asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// `uint32`: 0 no preference, 1 reduced.
    ReducedMotion,
    /// `bool`.
    EnableAnimations,
    /// A number, or a string of one where the KDE portal passes the config text on; 0 is off.
    AnimationDurationFactor,
}

impl Source {
    pub const ALL: [Source; 3] = [
        Source::ReducedMotion,
        Source::EnableAnimations,
        Source::AnimationDurationFactor,
    ];

    /// The portal namespace and key.
    pub fn key(self) -> (&'static str, &'static str) {
        match self {
            Source::ReducedMotion => ("org.freedesktop.appearance", "reduced-motion"),
            Source::EnableAnimations => ("org.gnome.desktop.interface", "enable-animations"),
            Source::AnimationDurationFactor => {
                ("org.kde.kdeglobals.KDE", "AnimationDurationFactor")
            }
        }
    }

    /// Whether `value` asks to reduce motion; `None` when it is of another type or range.
    fn reduce(self, value: &Setting) -> Option<bool> {
        match (self, value.unwrapped()) {
            (Source::ReducedMotion, Setting::Int(0)) => Some(false),
            (Source::ReducedMotion, Setting::Int(1)) => Some(true),
            (Source::EnableAnimations, Setting::Bool(enabled)) => Some(!enabled),
            (Source::AnimationDurationFactor, value) => {
                let factor = match value {
                    Setting::Double(factor) => *factor,
                    Setting::Int(factor) => *factor as f64,
                    Setting::Str(text) => text.trim().parse().ok()?,
                    _ => return None,
                };
                (factor.is_finite() && factor >= 0.0).then_some(factor == 0.0)
            }
            _ => None,
        }
    }
}

/// The first source `read` gives a usable value for decides; none of them: no reduce.
pub fn reduce_motion_from(mut read: impl FnMut(&str, &str) -> Option<Setting>) -> bool {
    Source::ALL
        .into_iter()
        .find_map(|source| {
            let (namespace, key) = source.key();
            source.reduce(&read(namespace, key)?)
        })
        .unwrap_or(false)
}

/// The last read value and when it was read; at most one refresh runs at a time.
#[derive(Debug)]
pub struct MotionCache {
    value: bool,
    read_at: Option<Instant>,
    refreshing: bool,
}

impl Default for MotionCache {
    fn default() -> Self {
        Self::new()
    }
}

impl MotionCache {
    /// No value read yet: motion is not reduced until the first read says so.
    pub const fn new() -> Self {
        Self {
            value: false,
            read_at: None,
            refreshing: false,
        }
    }

    /// The value to use now, and whether the caller is to start a refresh (then
    /// [`MotionCache::store`] must follow).
    pub fn get(&mut self, now: Instant) -> (bool, bool) {
        let stale = self
            .read_at
            .is_none_or(|read| now.saturating_duration_since(read) >= MOTION_CHECK);
        let refresh = stale && !self.refreshing;
        self.refreshing |= refresh;
        (self.value, refresh)
    }

    /// Ends a refresh; `None` (no answer in time) keeps the value it had.
    pub fn store(&mut self, value: Option<bool>, now: Instant) {
        if let Some(value) = value {
            self.value = value;
        }
        self.read_at = Some(now);
        self.refreshing = false;
    }
}

#[cfg(target_os = "linux")]
mod os {
    use std::sync::{Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    use zbus::zvariant::Value;

    use super::{MotionCache, Setting};

    const PORTAL_TIMEOUT: Duration = Duration::from_millis(500);

    static CACHE: Mutex<MotionCache> = Mutex::new(MotionCache::new());

    fn cache() -> MutexGuard<'static, MotionCache> {
        CACHE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn reduce_motion() -> bool {
        let (value, refresh) = cache().get(Instant::now());
        if refresh {
            let worker = std::thread::Builder::new()
                .name("toolcrab-motion".into())
                .spawn(|| {
                    let read = super::super::tray::within(PORTAL_TIMEOUT, read_portal);
                    cache().store(read, Instant::now());
                });
            if worker.is_err() {
                cache().store(None, Instant::now());
            }
        }
        value
    }

    fn read_portal() -> bool {
        let Ok(connection) = zbus::blocking::Connection::session() else {
            return false;
        };
        super::reduce_motion_from(|namespace, key| read_setting(&connection, namespace, key))
    }

    /// `ReadOne`, else the older `Read` for portals without it.
    fn read_setting(
        connection: &zbus::blocking::Connection,
        namespace: &str,
        key: &str,
    ) -> Option<Setting> {
        ["ReadOne", "Read"].into_iter().find_map(|method| {
            let reply = connection
                .call_method(
                    Some(super::super::portal::DESKTOP),
                    super::super::portal::DESKTOP_PATH,
                    Some("org.freedesktop.portal.Settings"),
                    method,
                    &(namespace, key),
                )
                .ok()?;
            let value: zbus::zvariant::OwnedValue = reply.body().deserialize().ok()?;
            Some(setting(&value))
        })
    }

    fn setting(value: &Value<'_>) -> Setting {
        match value {
            Value::Bool(value) => Setting::Bool(*value),
            Value::U32(value) => Setting::Int((*value).into()),
            Value::I32(value) => Setting::Int((*value).into()),
            Value::F64(value) => Setting::Double(*value),
            Value::Str(text) => Setting::Str(text.to_string()),
            Value::Value(inner) => Setting::Variant(Box::new(setting(inner))),
            _ => Setting::Other,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn bus_values_keep_their_type_and_their_variants() {
            let wrapped = Value::Value(Box::new(Value::U32(1)));
            assert_eq!(
                setting(&wrapped),
                Setting::Variant(Box::new(Setting::Int(1)))
            );
            assert_eq!(setting(&Value::Bool(false)), Setting::Bool(false));
            assert_eq!(setting(&Value::F64(0.5)), Setting::Double(0.5));
            assert_eq!(setting(&Value::Str("0".into())), Setting::Str("0".into()));
            assert_eq!(setting(&Value::U8(1)), Setting::Other);
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) use os::reduce_motion;

#[cfg(test)]
mod tests {
    use super::*;

    fn read_from(values: &[(Source, Setting)]) -> impl FnMut(&str, &str) -> Option<Setting> + '_ {
        move |namespace, key| {
            values
                .iter()
                .find(|(source, _)| source.key() == (namespace, key))
                .map(|(_, value)| value.clone())
        }
    }

    fn reduce(values: &[(Source, Setting)]) -> bool {
        reduce_motion_from(read_from(values))
    }

    fn wrapped(value: Setting) -> Setting {
        Setting::Variant(Box::new(value))
    }

    #[test]
    fn nothing_readable_is_no_reduce() {
        assert!(!reduce(&[]));
        assert!(!reduce(&[
            (Source::ReducedMotion, Setting::Other),
            (Source::EnableAnimations, Setting::Int(0)),
            (Source::AnimationDurationFactor, Setting::Bool(false)),
        ]));
    }

    #[test]
    fn the_appearance_key_decides_first() {
        assert!(reduce(&[(Source::ReducedMotion, Setting::Int(1))]));
        assert!(!reduce(&[(Source::ReducedMotion, Setting::Int(0))]));
        assert!(
            !reduce(&[
                (Source::ReducedMotion, Setting::Int(0)),
                (Source::EnableAnimations, Setting::Bool(false)),
            ]),
            "no preference is an answer"
        );
        assert!(reduce(&[
            (Source::ReducedMotion, Setting::Int(1)),
            (Source::EnableAnimations, Setting::Bool(true)),
            (Source::AnimationDurationFactor, Setting::Double(1.0)),
        ]));
    }

    #[test]
    fn an_unknown_appearance_value_asks_the_next_source() {
        for odd in [
            Setting::Int(2),
            Setting::Int(-1),
            Setting::Bool(true),
            Setting::Str("1".into()),
        ] {
            assert!(
                reduce(&[
                    (Source::ReducedMotion, odd.clone()),
                    (Source::EnableAnimations, Setting::Bool(false)),
                ]),
                "{odd:?}"
            );
            assert!(!reduce(&[(Source::ReducedMotion, odd.clone())]), "{odd:?}");
        }
    }

    #[test]
    fn gnome_animations_off_reduces() {
        assert!(reduce(&[(Source::EnableAnimations, Setting::Bool(false))]));
        assert!(!reduce(&[(Source::EnableAnimations, Setting::Bool(true))]));
        assert!(
            !reduce(&[
                (Source::EnableAnimations, Setting::Bool(true)),
                (Source::AnimationDurationFactor, Setting::Double(0.0)),
            ]),
            "GNOME answered first"
        );
        assert!(
            reduce(&[
                (Source::EnableAnimations, Setting::Str("false".into())),
                (Source::AnimationDurationFactor, Setting::Double(0.0)),
            ]),
            "a string is not GNOME's bool: KDE decides"
        );
    }

    #[test]
    fn a_kde_factor_of_zero_reduces_in_any_form() {
        for zero in [
            Setting::Double(0.0),
            Setting::Int(0),
            Setting::Str("0".into()),
            Setting::Str(" 0.0 ".into()),
        ] {
            assert!(
                reduce(&[(Source::AnimationDurationFactor, zero.clone())]),
                "{zero:?}"
            );
        }
        for running in [
            Setting::Double(1.0),
            Setting::Double(0.125),
            Setting::Int(2),
            Setting::Str("0.5".into()),
        ] {
            assert!(
                !reduce(&[(Source::AnimationDurationFactor, running.clone())]),
                "{running:?}"
            );
        }
        for odd in [
            Setting::Double(-1.0),
            Setting::Double(f64::NAN),
            Setting::Str("fast".into()),
            Setting::Str(String::new()),
            Setting::Bool(false),
        ] {
            assert!(
                !reduce(&[(Source::AnimationDurationFactor, odd.clone())]),
                "{odd:?}"
            );
        }
    }

    #[test]
    fn values_are_read_through_any_depth_of_variants() {
        assert!(reduce(&[(Source::ReducedMotion, wrapped(Setting::Int(1)))]));
        assert!(reduce(&[(
            Source::EnableAnimations,
            wrapped(wrapped(Setting::Bool(false)))
        )]));
        assert!(reduce(&[(
            Source::AnimationDurationFactor,
            wrapped(Setting::Str("0".into()))
        )]));
        assert!(!reduce(&[(Source::ReducedMotion, wrapped(Setting::Other))]));
    }

    #[test]
    fn later_sources_are_asked_only_while_none_answered() {
        let mut asked = Vec::new();
        let reduced = reduce_motion_from(|namespace, key| {
            asked.push((namespace.to_string(), key.to_string()));
            (key == "enable-animations").then_some(Setting::Bool(false))
        });
        assert!(reduced);
        assert_eq!(
            asked,
            [Source::ReducedMotion.key(), Source::EnableAnimations.key()]
                .map(|(namespace, key)| (namespace.to_string(), key.to_string()))
        );
    }

    #[test]
    fn the_cache_refreshes_once_when_stale_and_keeps_its_value_without_an_answer() {
        let start = Instant::now();
        let mut cache = MotionCache::new();
        assert_eq!(cache.get(start), (false, true), "never read: refresh");
        assert_eq!(cache.get(start), (false, false), "one refresh at a time");
        cache.store(Some(true), start);
        assert_eq!(cache.get(start), (true, false));
        let almost = start + MOTION_CHECK - Duration::from_millis(1);
        assert_eq!(cache.get(almost), (true, false), "still fresh");
        let stale = start + MOTION_CHECK;
        assert_eq!(cache.get(stale), (true, true), "stale at the check time");
        cache.store(None, stale);
        assert_eq!(cache.get(stale), (true, false), "no answer keeps the value");
        let later = stale + MOTION_CHECK;
        assert_eq!(cache.get(later), (true, true));
        cache.store(Some(false), later);
        assert_eq!(cache.get(later), (false, false));
        assert_eq!(
            cache.get(start),
            (false, false),
            "a clock read before the store is not stale"
        );
    }
}
