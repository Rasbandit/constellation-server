//! The server's admins (#270): who they are and the routes that manage them.
//!
//! An admin is an account with the admin role, or a name in `CONSTELLATION_ADMINS` (admins
//! whatever their role, so a server always has a way in). Admins review new catalogue games
//! (#192) and add or remove other admins here, by account name. A name the server sets cannot
//! be removed here, and the last admin is never removed. Anyone else gets 403.

use crate::accounts::{Identity, clean_name};
use crate::worlds::{Worlds, json_reply};
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, put};
use log::AdminDemoted;
use log::StoreError;
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::Arc;

type Reply = Result<Response, (StatusCode, String)>;

pub(crate) fn routes() -> Router<Arc<Worlds>> {
    Router::new()
        .route("/api/admins", get(list))
        .route("/api/admins/{name}", put(add).delete(remove))
}

fn failed(e: &StoreError) -> (StatusCode, String) {
    tracing::warn!(error = ?e, "admin store call failed");
    (StatusCode::SERVICE_UNAVAILABLE, "the store is unavailable".to_owned())
}

async fn only_admins(w: &Worlds, who: &Identity) -> Result<(), (StatusCode, String)> {
    if w.is_admin(who).await {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, "only an admin may do that".to_owned()))
    }
}

/// Every admin by name, each with whether the server sets it (`server`: not removable here).
async fn admins(w: &Worlds) -> Result<Vec<(String, bool)>, (StatusCode, String)> {
    let set = w.server_admins();
    let roles = w.db().admin_names().await.map_err(|e| failed(&e))?;
    let all: BTreeSet<&String> = set.iter().chain(roles.iter()).collect();
    Ok(all.into_iter().map(|n| (n.clone(), set.contains(n))).collect())
}

async fn reply(w: &Worlds) -> Reply {
    let list = admins(w).await?;
    let items: Vec<_> =
        list.iter().map(|(name, server)| json!({"name": name, "server": server})).collect();
    Ok(json_reply(StatusCode::OK, &json!({"admins": items})))
}

/// `GET /api/admins`: `{admins: [{name, server}]}`, by name.
async fn list(State(w): State<Arc<Worlds>>, who: Identity) -> Reply {
    only_admins(&w, &who).await?;
    reply(&w).await
}

/// `PUT /api/admins/{name}`: give an existing account the admin role (again is fine); 404
/// when there is no such account.
async fn add(State(w): State<Arc<Worlds>>, who: Identity, Path(name): Path<String>) -> Reply {
    only_admins(&w, &who).await?;
    let no_account = || (StatusCode::NOT_FOUND, "no such account".to_owned());
    let name = clean_name(&name).ok_or_else(no_account)?;
    if !w.db().user_set_admin(&name, true).await.map_err(|e| failed(&e))? {
        return Err(no_account());
    }
    tracing::info!(admin = name, by = who.name, "admin added");
    reply(&w).await
}

/// `DELETE /api/admins/{name}`: take the admin role away. 409 for a name the server sets
/// (`CONSTELLATION_ADMINS`) and for the last admin; 404 for a name that is not an admin.
async fn remove(State(w): State<Arc<Worlds>>, who: Identity, Path(name): Path<String>) -> Reply {
    only_admins(&w, &who).await?;
    let not_admin = || (StatusCode::NOT_FOUND, "that account is not an admin".to_owned());
    let name = clean_name(&name).ok_or_else(not_admin)?;
    if w.server_admins().contains(&name) {
        let why = "the server sets that admin (CONSTELLATION_ADMINS); remove it there";
        return Err((StatusCode::CONFLICT, why.to_owned()));
    }
    // The server's own admins are never removable here, so with one that has an account the
    // last role admin can go (a configured name nobody holds can't sign in, so it is no spare);
    // the check and the removal are one store call, so two at once cannot empty the list.
    let spare = !w.admin_accounts().await.0.is_empty();
    match w.db().user_demote_admin(&name, spare).await.map_err(|e| failed(&e))? {
        AdminDemoted::Demoted => {}
        AdminDemoted::NotAdmin => return Err(not_admin()),
        AdminDemoted::LastAdmin => {
            return Err((StatusCode::CONFLICT, "a server keeps at least one admin".to_owned()));
        }
    }
    tracing::info!(admin = name, by = who.name, "admin removed");
    reply(&w).await
}
