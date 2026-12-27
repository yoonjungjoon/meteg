//! Only the same-UID launcher may mint a ticket. Neither tickets nor sessions
//! survive a daemon restart. A window's token never authenticates another by cookie.
use crate::{
    Fault,
    dto::{ClientSession, ClientSessionPermissions as Permission, U63},
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

#[derive(Clone)]
pub struct Access {
    pub principal: String,
    pub project: Option<String>,
    pub run: bool,
    pub review: bool,
}

impl Access {
    pub fn local() -> Self {
        Self {
            principal: "local".into(),
            project: None,
            run: true,
            review: true,
        }
    }

    pub fn permits(&self, project: &str) -> bool {
        self.project.as_deref().is_none_or(|p| p == project)
    }
}

struct Session {
    access: Access,
    expires: i64,
    csrf: String,
}

#[derive(Default)]
struct Registry {
    codes: HashMap<String, (Access, i64)>,
    sessions: HashMap<String, Session>,
}

#[derive(Clone, Default)]
pub struct Sessions(Arc<Mutex<Registry>>);

pub(crate) fn secret() -> String {
    Uuid::new_v4().simple().to_string()
}

impl Sessions {
    pub fn issue(&self, access: Access) -> String {
        self.issue_at(access, now())
    }

    fn issue_at(&self, access: Access, at: i64) -> String {
        let mut guard = self.0.lock().unwrap();
        guard.codes.retain(|_, (_, until)| *until > at);
        let code = secret();
        guard.codes.insert(code.clone(), (access, at + 60_000));
        code
    }

    pub(crate) fn exchange(&self, code: &str, at: i64) -> Result<ClientSession, Fault> {
        let mut guard = self.0.lock().unwrap();
        let (access, _) = guard
            .codes
            .remove(code)
            .filter(|(_, until)| *until > at)
            .ok_or(Fault(401, "invalid_code"))?;
        guard.sessions.retain(|_, s| s.expires > at);
        let expires = at + 8 * 3_600_000;
        let mut permissions = vec![Permission::Read];
        if access.run {
            permissions.push(Permission::Run)
        }
        if access.review {
            permissions.push(Permission::Review)
        }
        let token = secret();
        let csrf = secret();
        guard.sessions.insert(
            token.clone(),
            Session {
                access,
                expires,
                csrf: csrf.clone(),
            },
        );
        Ok(ClientSession {
            session_token: token,
            csrf_token: csrf,
            expires_ms: U63(expires.to_string()),
            permissions,
        })
    }

    pub(crate) fn get(&self, token: &str, csrf: Option<&str>) -> Result<Access, Fault> {
        let guard = self.0.lock().unwrap();
        let session = guard
            .sessions
            .get(token)
            .filter(|s| s.expires > now())
            .ok_or(Fault(401, "session_expired"))?;
        if csrf.is_some_and(|c| c != session.csrf) {
            return Err(Fault(403, "csrf_failed"));
        }
        Ok(session.access.clone())
    }

    pub(crate) fn logout(&self, token: &str) {
        self.0.lock().unwrap().sessions.remove(token);
    }
}

#[test]
fn tickets_are_single_use_and_sessions_isolated() {
    let auth = Sessions::default();
    let at = now();
    let issue = || auth.issue_at(Access::local(), at);
    assert!(auth.exchange(&issue(), at + 60_000).is_err());
    let ticket = issue();
    let a = auth.exchange(&ticket, at + 59_999).unwrap();
    assert!(auth.exchange(&ticket, at).is_err());
    let b = auth.exchange(&issue(), at).unwrap();
    assert!(auth.get(&b.session_token, Some(&a.csrf_token)).is_err());
    auth.logout(&a.session_token);
    assert!(auth.get(&a.session_token, None).is_err());
    assert!(auth.get(&b.session_token, None).is_ok());
    let old = auth
        .exchange(&auth.issue_at(Access::local(), 0), 0)
        .unwrap();
    assert!(auth.get(&old.session_token, None).is_err());
}
