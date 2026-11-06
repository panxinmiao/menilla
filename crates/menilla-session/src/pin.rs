//! Typed PIN and TOTP answers; secret values are never formatted.
#[derive(Clone)]
pub struct EnvPin {
    pin: Option<String>,
    totp: Option<String>,
    /// Unix seconds now; the system clock, or a test's.
    clock: fn() -> u64,
}

impl Default for EnvPin {
    fn default() -> Self {
        Self {
            pin: None,
            totp: None,
            clock: system_unix_secs,
        }
    }
}

impl std::fmt::Debug for EnvPin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EnvPin(<redacted>)")
    }
}

fn system_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl EnvPin {
    /// The answer as this process's environment makes it.
    pub fn from_env() -> Self {
        let var = |k| std::env::var(k).ok().filter(|v| !v.is_empty());
        Self {
            pin: var("WOW_PIN"),
            totp: var("WOW_PIN_TOTP"),
            ..Self::default()
        }
    }

    /// The environment as read at the first ask, for the process: the glue manager's prompts and
    /// the IO thread's re-dials share one reading.
    pub fn process() -> &'static Self {
        static READ: std::sync::OnceLock<EnvPin> = std::sync::OnceLock::new();
        READ.get_or_init(Self::from_env)
    }

    /// An answer as a test makes it, on the clock `clock`.
    pub fn new(pin: Option<&str>, totp: Option<&str>, clock: fn() -> u64) -> Self {
        Self {
            pin: pin.map(str::to_string),
            totp: totp.map(str::to_string),
            clock,
        }
    }

    /// The PIN's digits, one per key, for the clock at `unix_secs`: `Ok(None)` when neither
    /// variable is set, `Err(why)` for a setting that cannot answer (the text never holds a
    /// value). `$WOW_PIN` goes as typed, 4 to 10 digits like the keypad's keys
    /// (`PINEntered`); the code of a TOTP goes as vmangos reads it ([`pin::code_digits`]).
    ///
    /// [`pin::code_digits`]: benilla_protocol::auth::pin::code_digits
    pub fn digits(&self, unix_secs: u64) -> Result<Option<Vec<u8>>, &'static str> {
        use benilla_protocol::auth::pin;
        match (&self.pin, &self.totp) {
            (None, None) => Ok(None),
            (Some(_), Some(_)) => Err("WOW_PIN and WOW_PIN_TOTP are both set; set one of them"),
            (Some(pin), None) => {
                if (4..=10).contains(&pin.len()) && pin.bytes().all(|b| b.is_ascii_digit()) {
                    Ok(Some(pin.bytes().map(|b| b - b'0').collect()))
                } else {
                    Err("WOW_PIN is not 4 to 10 digits")
                }
            }
            (None, Some(secret)) => {
                let key =
                    pin::base32_decode(secret).ok_or("WOW_PIN_TOTP is not a base32 secret")?;
                pin::totp_digits(&key, unix_secs)
                    .map(Some)
                    .ok_or("WOW_PIN_TOTP gave no code of 4 digits")
            }
        }
    }

    /// [`Self::digits`] for the clock now: asked at each PIN prompt, a re-dial's included.
    pub fn digits_now(&self) -> Result<Option<Vec<u8>>, &'static str> {
        self.digits((self.clock)())
    }
}
