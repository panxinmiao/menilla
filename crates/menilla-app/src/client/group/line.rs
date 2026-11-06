//! Pinned source DisplayError key/argText values; the consumer owns catalog delivery.
/// One argText argument; the list is ordered and mixed because a template's specifiers are:
/// `ERR_USE_LOCKED_WITH_SPELL_KNOWN_SI` takes a string then an integer (`0x5f34a9`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupArg {
    S(String),
    D(i64),
    /// The text of the VM global of this name, read when the line is shown (`0x703bf0`, the
    /// empty string when missing): for a line queued while the VM in hand is not the loaded
    /// interface's, which defines none of the strings the reference reads at its own display.
    Global(String),
    /// `GetUnitName`'s miss: the `UNKNOWNOBJECT` global (`0x60932e`, read when the line is
    /// shown), or `Unknown Being` (`0x860fa4`) when it is missing or empty (`0x609333`-`0x60933c`).
    UnknownObject,
}

/// One `DisplayError` (`0x496720`) message, whatever its surface: a GlobalStrings key and the
/// argText the reference pushes after the id, at most three strings (the guild event tail
/// `0x5e745f`). Extra arguments are ignored and a starved specifier shows verbatim, as
/// `SStrPrintf` does, so a short list is passed short.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupLine {
    pub key: &'static str,
    pub args: Vec<GroupArg>,
}

impl GroupLine {
    /// A message with no arguments.
    pub(crate) fn key(key: &'static str) -> Self {
        Self::args(key, Vec::new())
    }

    /// One string, the `_S` family.
    pub(crate) fn s(key: &'static str, s: impl Into<String>) -> Self {
        Self::args(key, vec![GroupArg::S(s.into())])
    }

    /// Several strings in push order, the `_SS`/`_SSS` family.
    pub(crate) fn strings(key: &'static str, args: &[&str]) -> Self {
        Self::args(
            key,
            args.iter().map(|s| GroupArg::S((*s).to_string())).collect(),
        )
    }

    /// A mixed list, for a template whose specifiers are not all `%s`.
    pub(crate) fn args(key: &'static str, args: Vec<GroupArg>) -> Self {
        Self { key, args }
    }

    /// The first string argument.
    #[cfg(test)]
    pub(crate) fn arg_s(&self) -> Option<&str> {
        self.args.iter().find_map(|a| match a {
            GroupArg::S(s) => Some(s.as_str()),
            GroupArg::D(_) | GroupArg::Global(_) | GroupArg::UnknownObject => None,
        })
    }

    /// The first integer argument.
    #[cfg(test)]
    pub(crate) fn arg_d(&self) -> Option<i64> {
        self.args.iter().find_map(|a| match a {
            GroupArg::D(d) => Some(*d),
            GroupArg::S(_) | GroupArg::Global(_) | GroupArg::UnknownObject => None,
        })
    }
}
