use crate::auth::{secret_for, AuthSecret};
use crate::config::models::{Account, SmtpSecurity};
use anyhow::{anyhow, Result};
use lettre::message::Message;
use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::AsyncTransport;
use lettre::{AsyncSmtpTransport, Tokio1Executor};

pub struct SmtpClient {
    account: Account,
    secret: AuthSecret,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtpMode {
    ImplicitTls,
    StartTls,
    Plain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmtpEndpoint {
    pub host: String,
    pub port: u16,
    pub mode: SmtpMode,
}

impl SmtpClient {
    pub async fn open(account_id: &str, account: Account) -> Result<Self> {
        let secret = secret_for(account_id, &account).await?;
        Ok(Self { account, secret })
    }

    pub async fn send_email(&self, to: &str, subject: &str, body: &str) -> Result<()> {
        let email = crate::email::compose::build_outgoing(&crate::email::compose::Outgoing {
            from: self.account.email.clone(),
            to: vec![to.to_string()],
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: subject.to_string(),
            text: body.to_string(),
            html: None,
            attachments: Vec::new(),
            in_reply_to: None,
            references: None,
        })?;
        self.dispatch(email).await
    }

    pub async fn send_message(&self, email: Message) -> Result<()> {
        self.dispatch(email).await
    }

    pub async fn check_login(&self) -> Result<()> {
        let mailer = build_mailer(&self.account, &self.secret)?;
        mailer.test_connection().await.map_err(|err| {
            anyhow!(
                "Failed to connect to SMTP: {}",
                redact(&self.account, &self.secret, err)
            )
        })?;
        Ok(())
    }

    async fn dispatch(&self, email: Message) -> Result<()> {
        let mailer = build_mailer(&self.account, &self.secret)?;
        mailer.send(email).await.map_err(|err| {
            anyhow!(
                "Failed to send email: {}",
                redact(&self.account, &self.secret, err)
            )
        })?;
        Ok(())
    }
}

/// Хост и порт передаются отдельно: `relay` принимает только имя, порт задаётся следом.
/// `ssl` / `tls` — implicit TLS, `starttls` — STARTTLS, `none` — открытый канал.
pub fn smtp_endpoint(account: &Account) -> Result<SmtpEndpoint> {
    let host = account
        .smtp_host
        .as_deref()
        .map(str::trim)
        .filter(|host| !host.is_empty())
        .ok_or_else(|| anyhow!("SMTP host not configured"))?;
    if host.contains(':') {
        return Err(anyhow!(
            "SMTP host must be a hostname; set the port in smtp_port"
        ));
    }

    let mode = match account.smtp_security {
        Some(SmtpSecurity::Ssl | SmtpSecurity::Tls) => SmtpMode::ImplicitTls,
        Some(SmtpSecurity::Starttls) => SmtpMode::StartTls,
        Some(SmtpSecurity::None) => SmtpMode::Plain,
        None => match account.smtp_port {
            Some(465) => SmtpMode::ImplicitTls,
            Some(25) => SmtpMode::Plain,
            _ => SmtpMode::StartTls,
        },
    };
    let port = account.smtp_port.unwrap_or(match mode {
        SmtpMode::ImplicitTls => 465,
        SmtpMode::StartTls => 587,
        SmtpMode::Plain => 25,
    });
    Ok(SmtpEndpoint {
        host: host.to_string(),
        port,
        mode,
    })
}

pub(crate) fn build_mailer(
    account: &Account,
    secret: &AuthSecret,
) -> Result<AsyncSmtpTransport<Tokio1Executor>> {
    let endpoint = smtp_endpoint(account)?;
    let (identity, password) = match secret {
        AuthSecret::Password(password) => (account.email.clone(), password.clone()),
        AuthSecret::AccessToken(token) => (account.email.clone(), token.clone()),
    };
    let credentials = Credentials::new(identity, password);
    let builder = match endpoint.mode {
        SmtpMode::ImplicitTls => {
            AsyncSmtpTransport::<Tokio1Executor>::relay(&endpoint.host)?.port(endpoint.port)
        }
        SmtpMode::StartTls => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&endpoint.host)?
            .port(endpoint.port),
        SmtpMode::Plain => AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&endpoint.host)
            .port(endpoint.port),
    };
    let builder = if matches!(secret, AuthSecret::AccessToken(_)) {
        builder.authentication(vec![Mechanism::Xoauth2])
    } else {
        builder
    };
    Ok(builder.credentials(credentials).build())
}

fn redact(account: &Account, secret: &AuthSecret, err: impl std::fmt::Display) -> String {
    let mut extra = vec![account.password.clone()];
    if let Some(value) = &account.oauth_client_secret {
        extra.push(value.clone());
    }
    secret.redact(&extra, err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::models::ImapSecurity;

    fn account(security: Option<SmtpSecurity>, port: Option<u16>) -> Account {
        Account {
            email: "user@example.com".to_string(),
            password: "app-secret".to_string(),
            imap_host: None,
            imap_port: None,
            imap_security: None::<ImapSecurity>,
            smtp_host: Some("smtp.example.com".to_string()),
            smtp_port: port,
            smtp_security: security,
            aliases: None,
            enabled: true,
            auth: crate::config::AuthMethod::Password,
            oauth_client_id: None,
            oauth_client_secret: None,
            oauth_token_file: None,
        }
    }

    #[test]
    fn security_selects_mode_and_host_stays_separate_from_port() {
        let ssl = smtp_endpoint(&account(Some(SmtpSecurity::Ssl), Some(465))).unwrap();
        assert_eq!(ssl.host, "smtp.example.com");
        assert!(!ssl.host.contains(':'));
        assert_eq!(ssl.port, 465);
        assert_eq!(ssl.mode, SmtpMode::ImplicitTls);
        build_mailer(
            &account(Some(SmtpSecurity::Ssl), Some(465)),
            &AuthSecret::Password("app-secret".to_string()),
        )
        .unwrap();

        let tls = smtp_endpoint(&account(Some(SmtpSecurity::Tls), None)).unwrap();
        assert_eq!(tls.mode, SmtpMode::ImplicitTls);
        assert_eq!(tls.port, 465);
        build_mailer(
            &account(Some(SmtpSecurity::Tls), None),
            &AuthSecret::Password("app-secret".to_string()),
        )
        .unwrap();

        let start = smtp_endpoint(&account(Some(SmtpSecurity::Starttls), None)).unwrap();
        assert_eq!(start.mode, SmtpMode::StartTls);
        assert_eq!(start.port, 587);
        build_mailer(
            &account(Some(SmtpSecurity::Starttls), Some(587)),
            &AuthSecret::Password("app-secret".to_string()),
        )
        .unwrap();

        let plain = smtp_endpoint(&account(Some(SmtpSecurity::None), Some(3025))).unwrap();
        assert_eq!(plain.mode, SmtpMode::Plain);
        assert_eq!(plain.port, 3025);
        build_mailer(
            &account(Some(SmtpSecurity::None), Some(3025)),
            &AuthSecret::Password("app-secret".to_string()),
        )
        .unwrap();

        let plain_on_465 = smtp_endpoint(&account(Some(SmtpSecurity::None), Some(465))).unwrap();
        assert_eq!(plain_on_465.mode, SmtpMode::Plain);
        assert_eq!(plain_on_465.port, 465);
    }

    #[test]
    fn missing_security_follows_the_port_and_a_colon_in_the_host_is_rejected() {
        assert_eq!(
            smtp_endpoint(&account(None, Some(465))).unwrap().mode,
            SmtpMode::ImplicitTls
        );
        assert_eq!(
            smtp_endpoint(&account(None, Some(25))).unwrap().mode,
            SmtpMode::Plain
        );
        assert_eq!(
            smtp_endpoint(&account(None, None)).unwrap().mode,
            SmtpMode::StartTls
        );
        assert_eq!(smtp_endpoint(&account(None, None)).unwrap().port, 587);

        let mut broken = account(Some(SmtpSecurity::Ssl), Some(465));
        broken.smtp_host = Some("smtp.example.com:465".to_string());
        let err = smtp_endpoint(&broken).unwrap_err().to_string();
        assert!(err.contains("smtp_port"));
        assert!(!err.contains("app-secret"));
    }

    #[test]
    fn send_errors_do_not_keep_the_password() {
        let account = account(Some(SmtpSecurity::None), Some(2525));
        let text = redact(
            &account,
            &AuthSecret::Password("app-secret".to_string()),
            "535 app-secret rejected",
        );
        assert!(!text.contains("app-secret"));
        assert!(text.contains("***"));
        let oauth = redact(
            &account,
            &AuthSecret::AccessToken("access-token-value".to_string()),
            "535 access-token-value rejected",
        );
        assert!(!oauth.contains("access-token-value"));
    }
}
