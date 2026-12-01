//! User-facing messages kept as i18n ids plus arguments and translated at
//! render time, so a notice already on screen follows a language switch.

use tafiql_core::ConnectError;

use crate::i18n::I18n;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: &'static str,
    pub args: Vec<(&'static str, String)>,
}

impl Message {
    pub fn new(id: &'static str) -> Self {
        Self {
            id,
            args: Vec::new(),
        }
    }

    pub fn arg(mut self, name: &'static str, value: impl ToString) -> Self {
        self.args.push((name, value.to_string()));
        self
    }

    pub fn render(&self, i18n: &I18n) -> String {
        let args: Vec<_> = self
            .args
            .iter()
            .map(|(name, value)| (*name, value.as_str().into()))
            .collect();
        i18n.tr_args(self.id, &args)
    }
}

/// An actionable explanation of a failed connection attempt.
pub fn connect_error(error: &ConnectError) -> Message {
    match error {
        ConnectError::Unreachable { host, port, detail } => Message::new("error-unreachable")
            .arg("host", host)
            .arg("port", port)
            .arg("detail", detail),
        ConnectError::AuthFailed { user, detail } => Message::new("error-auth")
            .arg("user", user)
            .arg("detail", detail),
        ConnectError::PasswordMissing { user } => {
            Message::new("error-password-missing").arg("user", user)
        }
        ConnectError::UnknownDatabase { database } => {
            Message::new("error-unknown-db").arg("database", database)
        }
        ConnectError::Tls(detail) => Message::new("error-tls").arg("detail", detail),
        ConnectError::Other(detail) => Message::new("error-connect-other").arg("detail", detail),
    }
}
