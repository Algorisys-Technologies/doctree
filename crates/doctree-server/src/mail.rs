//! Outgoing email.
//!
//! - Production: any SMTP server (`DOCTREE_SMTP_URL`, e.g. `smtps://user:pass@host`).
//! - Development: Mailpit from docker compose (`smtp://127.0.0.1:1025`, inbox at
//!   http://localhost:8025).
//! - Nothing configured: emails are written to the log.
//! - Tests: an in-memory outbox.
//!
//! Mail is sent in the background, so a request never waits for SMTP and its
//! timing says nothing about whether an address has an account.

use std::sync::{Arc, Mutex};

use lettre::message::{Mailbox, header::ContentType};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Email {
    pub to: String,
    pub subject: String,
    pub body: String,
}

enum Transport {
    Smtp(AsyncSmtpTransport<Tokio1Executor>),
    Log,
    Memory(Arc<Mutex<Vec<Email>>>),
}

pub struct Mailer {
    transport: Transport,
    from: Mailbox,
    /// The web app's address, for links. Configured, never taken from a request:
    /// a link pointing elsewhere would hand the token to whoever runs that site.
    pub app_url: String,
}

impl Mailer {
    pub fn from_env() -> anyhow::Result<Self> {
        let from = std::env::var("DOCTREE_MAIL_FROM")
            .unwrap_or_else(|_| "Doctree <no-reply@doctree.localhost>".into());
        let app_url =
            std::env::var("DOCTREE_APP_URL").unwrap_or_else(|_| "http://localhost:5173".into());
        let transport = match std::env::var("DOCTREE_SMTP_URL") {
            Ok(url) => {
                Transport::Smtp(AsyncSmtpTransport::<Tokio1Executor>::from_url(&url)?.build())
            }
            Err(_) => {
                tracing::warn!("DOCTREE_SMTP_URL is not set: emails go to the log");
                Transport::Log
            }
        };
        Ok(Self {
            transport,
            from: from.parse()?,
            app_url: app_url.trim_end_matches('/').to_owned(),
        })
    }

    /// An outbox in memory; read it back with the returned handle.
    pub fn memory(app_url: &str) -> (Self, Arc<Mutex<Vec<Email>>>) {
        let outbox = Arc::new(Mutex::new(Vec::new()));
        let mailer = Self {
            transport: Transport::Memory(outbox.clone()),
            from: "Doctree <no-reply@doctree.localhost>"
                .parse()
                .expect("valid mailbox"),
            app_url: app_url.into(),
        };
        (mailer, outbox)
    }

    /// A link into the web app, e.g. `link("/invite/abc")` → `https://app/#/invite/abc`.
    /// The token sits in the fragment, which browsers never send to servers or in Referer headers.
    pub fn link(&self, route: &str) -> String {
        format!("{}/#{route}", self.app_url)
    }

    /// Queue an email. Failures are logged, not returned.
    pub fn send(self: &Arc<Self>, email: Email) {
        let this = self.clone();
        tokio::spawn(async move {
            if let Err(err) = this.deliver(&email).await {
                tracing::error!(to = %email.to, "could not send email: {err}");
            }
        });
    }

    async fn deliver(&self, email: &Email) -> anyhow::Result<()> {
        match &self.transport {
            Transport::Memory(outbox) => outbox.lock().expect("outbox lock").push(email.clone()),
            Transport::Log => {
                tracing::info!("email to {}: {}\n{}", email.to, email.subject, email.body)
            }
            Transport::Smtp(smtp) => {
                let message = Message::builder()
                    .from(self.from.clone())
                    .to(email.to.parse()?)
                    .subject(&email.subject)
                    .header(ContentType::TEXT_PLAIN)
                    .body(email.body.clone())?;
                smtp.send(message).await?;
            }
        }
        Ok(())
    }
}
