//! Who is asking raveld, and whether they may. Every request passes here
//! before its handler, so the whole rule is in one file.
//!
//! The checking itself is tessera's (the stack's shared crate): the token,
//! the machine's key list, service grants, the machine owner, and the rule
//! for each kind of route under each mode. ravel only says which route is
//! which kind.
//!
//! The mode is `auth_mode` in Subtexture's `config.toml`, read again every
//! two seconds, so it can be changed without a restart. A config that cannot
//! be read or names no known mode is held as `enforced`.
//!
//! | Route | permissive | enforced |
//! |---|---|---|
//! | `GET /ravel/health`, `/ravel/stores`, `/ravel/whoami` | open | open (`/ravel/stores` leaves out folders for a caller who does not own them) |
//! | every read of a soul | open; a token that is sent must be good | the soul itself or the machine owner; a service also needs `ravel:read` |
//! | `POST /ravel/{org}/{store}/sync`, `/import`, `/topology` | open without a token; a token must be the soul's or the owner's | the soul itself or the machine owner; a service also needs `ravel:write` |
//! | `POST /ravel/sync`, `POST /ravel/shutdown` | open without a token; a token must be the owner's own | the machine owner's own token |
//!
//! Every graph ravel keeps is private to its soul, so a read is all of a
//! store or none of it.
//!
//! A soul is matched by its first commit, not by its address: the address
//! in a token changes when a soul takes a username or a squad, the first
//! commit never does.

use super::registry::Soul;
use super::Daemon;
use axum::extract::{Request, State};
use axum::http::{header, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use std::sync::Arc;
use tessera::{AuthMode, Caller, Denial, Owner, StoreIdentity};

pub const READ: &str = "ravel:read";
pub const WRITE: &str = "ravel:write";

/// What a route asks of its caller.
#[derive(Debug, PartialEq, Eq)]
pub enum Needs<'a> {
    Nothing,
    /// Read the store this route names: its org and its store.
    ReadSoul(&'a str, &'a str),
    /// A path that names no store: no handler answers it.
    Read,
    /// Write to the store this route names.
    WriteSoul(&'a str, &'a str),
    MachineOwner,
}

/// The one table of routes. A path under a store that is not listed here is
/// a read of that store.
pub fn needs<'a>(method: &Method, path: &'a str) -> Needs<'a> {
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    match (method, parts.as_slice()) {
        // whoami names its caller itself, token or none.
        (&Method::GET, ["ravel", "health"])
        | (&Method::GET, ["ravel", "stores"])
        | (&Method::GET, ["ravel", "whoami"]) => Needs::Nothing,
        (&Method::POST, ["ravel", "sync"]) | (&Method::POST, ["ravel", "shutdown"]) => {
            Needs::MachineOwner
        }
        (&Method::POST, ["ravel", org, store, "sync"])
        | (&Method::POST, ["ravel", org, store, "import"])
        | (&Method::POST, ["ravel", org, store, "topology"]) => Needs::WriteSoul(org, store),
        (_, ["ravel", org, store, _, ..]) => Needs::ReadSoul(org, store),
        _ => Needs::Read,
    }
}

/// A refusal: the status, what to tell the caller, and the RFC 6750 header.
#[derive(Debug, PartialEq, Eq)]
pub struct Refusal {
    pub status: u16,
    pub reason: String,
    pub www_authenticate: Option<String>,
}

impl From<Denial> for Refusal {
    fn from(d: Denial) -> Self {
        Refusal {
            status: d.http_status(),
            www_authenticate: d.www_authenticate(),
            reason: d.reason().to_string(),
        }
    }
}

/// The decision, with no HTTP in it. `soul` is the soul a route names, when
/// raveld serves one by that name; with none, the handler answers 404, which
/// says more than a refusal would.
pub fn decide(
    needs: &Needs<'_>,
    mode: AuthMode,
    caller: Option<&Caller>,
    soul: Option<&Soul>,
    owner: Option<&Owner>,
) -> Result<(), Refusal> {
    fn store<'a>(org: &'a str, name: &'a str, soul: &'a Soul) -> StoreIdentity<'a> {
        StoreIdentity::new(org, name).with_genesis(Some(soul.genesis.as_str()))
    }
    match (needs, soul) {
        (Needs::Nothing, _) | (Needs::Read, _) => Ok(()),
        // No soul by that name. A caller with no token is told to send one
        // before being told what exists; anyone else gets the handler's 404.
        (Needs::ReadSoul(org, name) | Needs::WriteSoul(org, name), None) => {
            if mode.is_enforced() && caller.is_none() {
                return Err(Denial::Unauthenticated(format!(
                    "{org}/{name} requires Authorization: Bearer <token>"
                ))
                .into());
            }
            Ok(())
        }
        (Needs::ReadSoul(org, name), Some(soul)) => {
            // No graph list: tessera then holds the whole store as private
            // to its soul, which is what every ravel graph is.
            let id = store(org, name, soul);
            Ok(tessera::check_store_read(
                mode,
                caller,
                &id,
                &[],
                READ,
                owner,
            )?)
        }
        (Needs::WriteSoul(org, name), Some(soul)) => {
            let id = store(org, name, soul);
            Ok(tessera::check_store_write(mode, caller, &id, WRITE, owner)?)
        }
        (Needs::MachineOwner, _) => Ok(tessera::check_machine_owner(mode, caller, owner)?),
    }
}

fn respond(r: Refusal) -> Response {
    let status = StatusCode::from_u16(r.status).unwrap_or(StatusCode::FORBIDDEN);
    let mut resp = (status, Json(json!({ "error": r.reason }))).into_response();
    if let Some(v) = r.www_authenticate.and_then(|v| v.parse().ok()) {
        resp.headers_mut().insert(header::WWW_AUTHENTICATE, v);
    }
    resp
}

pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The layer every route sits behind.
pub async fn check(State(d): State<Arc<Daemon>>, req: Request, next: Next) -> Response {
    let needs = needs(req.method(), req.uri().path());
    if needs == Needs::Nothing {
        return next.run(req).await;
    }
    let authorization = req
        .headers()
        .get(header::AUTHORIZATION)
        .map(|v| v.to_str().unwrap_or("\u{0}"));
    // A header that is sent and is not a good token is refused on every
    // route and in every mode: a caller who thinks it is identified must
    // not be served as nobody.
    let caller = match d.keys.identify(authorization, now()) {
        Ok(c) => c,
        Err(why) => {
            return respond(Refusal {
                status: 401,
                www_authenticate: Some(tessera::www_authenticate_invalid_token(&why.0)),
                reason: why.0,
            })
        }
    };
    let owner = match d.keys.owner() {
        Ok(o) => o,
        Err(why) => {
            return respond(Refusal {
                status: 500,
                reason: format!("the machine owner record cannot be read: {}", why.0),
                www_authenticate: None,
            })
        }
    };
    let soul = match &needs {
        Needs::ReadSoul(org, store) | Needs::WriteSoul(org, store) => d.soul_named(org, store).ok(),
        _ => None,
    };
    match decide(&needs, d.auth_mode(), caller.as_ref(), soul, owner.as_ref()) {
        Ok(()) => next.run(req).await,
        Err(r) => respond(r),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AuthMode::{Enforced, Permissive};

    const ME: &str = "1111aaaa2222bbbb3333cccc4444dddd5555eeee";
    const OTHER: &str = "6666ffff7777aaaa8888bbbb9999cccc0000dddd";
    const BOSS: &str = "abcdef0123456789abcdef0123456789abcdef01";
    const READ_ME: Needs<'static> = Needs::ReadSoul("orchard", "juniper");
    const WRITE_ME: Needs<'static> = Needs::WriteSoul("orchard", "juniper");

    fn caller(genesis: &str) -> Caller {
        Caller {
            subject: format!("https://subtexture.org/soul/Soul/{genesis}"),
            genesis: genesis.into(),
            username: None,
            squad: None,
            actor: None,
            scope: None,
            expires: u64::MAX,
        }
    }

    fn service(genesis: &str, scopes: &[&str]) -> Caller {
        Caller {
            actor: Some("subtexture-ui".into()),
            scope: Some(scopes.iter().map(|s| s.to_string()).collect()),
            ..caller(genesis)
        }
    }

    fn soul() -> Soul {
        Soul {
            id: ME[..6].into(),
            genesis: ME.into(),
            path: "/x".into(),
        }
    }

    fn owner() -> Owner {
        Owner {
            owner: format!("https://subtexture.org/soul/Soul/{BOSS}"),
            genesis: BOSS.into(),
            since: 0,
        }
    }

    fn go(n: &Needs<'_>, mode: AuthMode, c: Option<Caller>) -> Result<(), u16> {
        decide(n, mode, c.as_ref(), Some(&soul()), Some(&owner())).map_err(|r| r.status)
    }

    /// This machine's real key list against a real session token:
    /// `RAVEL_TOKEN=$(git lex identity token) cargo test real_token -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_token_is_identified() {
        let keys = tessera::HostKeys::new(crate::daemon::identity_dir().join("jwks.json"));
        let header = format!(
            "Bearer {}",
            std::env::var("RAVEL_TOKEN").expect("RAVEL_TOKEN")
        );
        let c = keys
            .identify(Some(&header), now())
            .unwrap()
            .expect("a caller");
        let owner = keys.owner().unwrap();
        println!(
            "genesis {} username {:?} squad {:?} actor {:?}",
            c.genesis, c.username, c.squad, c.actor
        );
        let me = Soul {
            id: c.genesis[..6].into(),
            genesis: c.genesis.clone(),
            path: "/x".into(),
        };
        assert!(decide(&WRITE_ME, Enforced, Some(&c), Some(&me), owner.as_ref()).is_ok());
    }

    #[test]
    fn the_route_table() {
        assert_eq!(needs(&Method::GET, "/ravel/health"), Needs::Nothing);
        assert_eq!(needs(&Method::GET, "/ravel/stores"), Needs::Nothing);
        assert_eq!(needs(&Method::GET, "/ravel/whoami"), Needs::Nothing);
        assert_eq!(needs(&Method::POST, "/ravel/sync"), Needs::MachineOwner);
        assert_eq!(needs(&Method::POST, "/ravel/shutdown"), Needs::MachineOwner);
        for write in ["sync", "import", "topology"] {
            assert_eq!(
                needs(&Method::POST, &format!("/ravel/orchard/juniper/{write}")),
                WRITE_ME
            );
        }
        for read in ["query", "sparql"] {
            assert_eq!(
                needs(&Method::POST, &format!("/ravel/orchard/juniper/{read}")),
                READ_ME
            );
        }
        assert_eq!(
            needs(&Method::GET, "/ravel/orchard/juniper/sparql"),
            READ_ME
        );
        assert_eq!(
            needs(&Method::GET, "/ravel/orchard/juniper/memory"),
            READ_ME
        );
        assert_eq!(
            needs(&Method::GET, "/ravel/orchard/juniper/topology/abc/turns"),
            READ_ME
        );
        // A route added later and not listed is held as a read of its store,
        // never open.
        assert_eq!(
            needs(&Method::GET, "/ravel/orchard/juniper/anything-new"),
            READ_ME
        );
        // GET on a write path is not a write.
        assert_eq!(needs(&Method::GET, "/ravel/shutdown"), Needs::Read);
    }

    #[test]
    fn permissive_reads_are_open_and_enforced_reads_are_the_souls_own() {
        assert_eq!(go(&READ_ME, Permissive, None), Ok(()));
        assert_eq!(go(&READ_ME, Permissive, Some(caller(OTHER))), Ok(()));
        let r = decide(&READ_ME, Enforced, None, Some(&soul()), Some(&owner())).unwrap_err();
        assert_eq!(r.status, 401);
        assert!(r.www_authenticate.is_some());
        assert_eq!(go(&READ_ME, Enforced, Some(caller(ME))), Ok(()));
        assert_eq!(go(&READ_ME, Enforced, Some(caller(BOSS))), Ok(()));
        // Another soul reads nothing: every ravel graph is private.
        assert_eq!(go(&READ_ME, Enforced, Some(caller(OTHER))), Err(403));
    }

    #[test]
    fn a_service_reads_only_with_the_read_scope() {
        assert_eq!(go(&READ_ME, Enforced, Some(service(ME, &[READ]))), Ok(()));
        assert_eq!(
            go(&READ_ME, Enforced, Some(service(ME, &["pan:read"]))),
            Err(403)
        );
        assert_eq!(go(&READ_ME, Enforced, Some(service(BOSS, &[READ]))), Ok(()));
    }

    #[test]
    fn a_soul_writes_to_itself_and_to_no_other() {
        for mode in [Permissive, Enforced] {
            assert_eq!(go(&WRITE_ME, mode, Some(caller(ME))), Ok(()));
            assert_eq!(go(&WRITE_ME, mode, Some(caller(BOSS))), Ok(()));
            assert_eq!(go(&WRITE_ME, mode, Some(caller(OTHER))), Err(403));
        }
        // No token: this machine's own tools under permissive, nobody under
        // enforced.
        assert_eq!(go(&WRITE_ME, Permissive, None), Ok(()));
        assert_eq!(go(&WRITE_ME, Enforced, None), Err(401));
    }

    #[test]
    fn a_soul_is_matched_by_first_commit_whatever_its_address() {
        let mut c = caller(ME);
        c.subject = "https://subtexture.org/orchard/juniper/soul/Soul/juniper".into();
        assert_eq!(go(&WRITE_ME, Enforced, Some(c)), Ok(()));
    }

    #[test]
    fn a_service_writes_only_with_the_write_scope() {
        for mode in [Permissive, Enforced] {
            assert_eq!(go(&WRITE_ME, mode, Some(service(ME, &[WRITE]))), Ok(()));
            assert_eq!(go(&WRITE_ME, mode, Some(service(ME, &[READ]))), Err(403));
        }
    }

    #[test]
    fn only_the_machine_owner_stops_raveld_once_enforced() {
        assert_eq!(go(&Needs::MachineOwner, Permissive, None), Ok(()));
        assert_eq!(go(&Needs::MachineOwner, Enforced, None), Err(401));
        for mode in [Permissive, Enforced] {
            assert_eq!(go(&Needs::MachineOwner, mode, Some(caller(ME))), Err(403));
            assert_eq!(go(&Needs::MachineOwner, mode, Some(caller(BOSS))), Ok(()));
            assert_eq!(
                go(&Needs::MachineOwner, mode, Some(service(BOSS, &[WRITE]))),
                Err(403)
            );
        }
        let r = decide(
            &Needs::MachineOwner,
            Enforced,
            Some(&caller(BOSS)),
            None,
            None,
        );
        assert_eq!(r.unwrap_err().status, 403);
    }

    #[test]
    fn a_route_that_names_no_soul_raveld_serves_is_left_to_its_handler() {
        let c = caller(OTHER);
        assert!(decide(&READ_ME, Enforced, Some(&c), None, Some(&owner())).is_ok());
        assert!(decide(&READ_ME, Permissive, None, None, Some(&owner())).is_ok());
        // Enforced and no token: asked for one first, whatever exists.
        let r = decide(&READ_ME, Enforced, None, None, Some(&owner())).unwrap_err();
        assert_eq!(r.status, 401);
    }
}
