//! Creating teams and managing who is on them.

mod new;

use serde::Deserialize;
use topcoat::{
    Result,
    context::Cx,
    router::{
        content::Form,
        error::{SeeOther, forbidden, see_other},
        route,
    },
};

use crate::{
    auth::{Web, require_user, store},
    store::{Actor, StoreError},
};

#[derive(Deserialize)]
struct Rename {
    team: i64,
    name: String,
}

#[route(POST "/teams/rename")]
async fn rename(cx: &Cx, Form(input): Form<Rename>) -> Result<SeeOther> {
    let me = require_user(cx).await?;
    let store = store(cx);
    if !store.is_team_admin(input.team, me.id).web()? {
        return Err(forbidden().into());
    }
    match store.rename_team(input.team, &input.name) {
        Ok(team) => Ok(see_other(team.url())),
        // A name the store turns down leaves the old name in place, and the page says why.
        // The reason travels to the team page by ticket, so that loading that page again
        // does not send the form again.
        Err(StoreError::Invalid(message)) => {
            let ticket = store.show_once(me.id, format!("{}\u{1f}{message}", input.name));
            Ok(see_other(format!("{}?rename={ticket}#name", store.team(input.team).web()?.url())))
        }
        Err(error) => Err(error).web(),
    }
}

/// A new team name that was turned down, shown on the team page with the reason.
pub struct RenameFailed {
    pub name: String,
    pub message: String,
}

#[derive(Deserialize)]
struct TeamId {
    team: i64,
}

#[derive(Deserialize)]
struct SsoGroup {
    team: i64,
    #[serde(default)]
    group: String,
}

/// Names the group at the identity provider whose people join the team.
#[route(POST "/teams/sso-group")]
async fn set_sso_group(cx: &Cx, Form(input): Form<SsoGroup>) -> Result<SeeOther> {
    let me = require_user(cx).await?;
    let store = store(cx);
    if !store.is_team_admin(input.team, me.id).web()? {
        return Err(forbidden().into());
    }
    // A name that is too long leaves the group as it was.
    let _ = store.set_team_sso_group(input.team, &input.group);
    Ok(see_other(format!("{}#sso-group", store.team(input.team).web()?.url())))
}

#[route(POST "/teams/invite")]
async fn rotate_invite(cx: &Cx, Form(input): Form<TeamId>) -> Result<SeeOther> {
    let me = require_user(cx).await?;
    let store = store(cx);
    if !store.is_team_admin(input.team, me.id).web()? {
        return Err(forbidden().into());
    }
    store.rotate_team_invite(input.team).web()?;
    Ok(see_other(store.team(input.team).web()?.url()))
}

#[derive(Deserialize)]
struct MemberRef {
    team: i64,
    user: i64,
    #[serde(default)]
    admin: bool,
}

/// Removes a member. Admins can remove anyone, and anyone can leave.
#[route(POST "/teams/remove")]
async fn remove(cx: &Cx, Form(input): Form<MemberRef>) -> Result<SeeOther> {
    let me = require_user(cx).await?;
    let store = store(cx);
    let own = input.user == me.id;
    let allowed = store.is_team_admin(input.team, me.id).web()?
        || (own && store.is_member(input.team, me.id).web()?);
    if !allowed {
        return Err(forbidden().into());
    }
    // The last admin cannot go. The team page says why, and offers no button for it.
    let removed = store.remove_member(Actor::user(me.id), input.team, input.user).is_ok();
    if own && removed {
        return Ok(see_other("/"));
    }
    Ok(see_other(store.team(input.team).web()?.url()))
}

/// A link that lets a member set a new password, shown once to the admin who asked.
pub struct ResetLink {
    pub user: i64,
    pub code: String,
}

/// Makes a link for a member who forgot their password. The admin passes it on.
#[route(POST "/teams/reset")]
async fn reset(cx: &Cx, Form(input): Form<MemberRef>) -> Result<SeeOther> {
    let me = require_user(cx).await?;
    let store = store(cx);
    if !store.is_member(input.team, input.user).web()? || !store.can_reset_password(me.id, input.user).web()? {
        return Err(forbidden().into());
    }
    let code = store.create_password_reset(input.user).web()?;
    // The team page that follows shows the link once. Its address carries a ticket, not
    // the link, and loading it again does not make another link.
    let ticket = store.show_once(me.id, format!("{}:{code}", input.user));
    Ok(see_other(format!("{}?reset={ticket}", store.team(input.team).web()?.url())))
}

#[route(POST "/teams/role")]
async fn role(cx: &Cx, Form(input): Form<MemberRef>) -> Result<SeeOther> {
    let me = require_user(cx).await?;
    let store = store(cx);
    if !store.is_team_admin(input.team, me.id).web()? {
        return Err(forbidden().into());
    }
    let _ = store.set_member_admin(input.team, input.user, input.admin);
    Ok(see_other(store.team(input.team).web()?.url()))
}

/// Deletes a team with all of its boards. Only its admins can.
#[route(POST "/teams/delete")]
async fn delete(cx: &Cx, Form(input): Form<TeamId>) -> Result<SeeOther> {
    let me = require_user(cx).await?;
    let store = store(cx);
    if !store.is_team_admin(input.team, me.id).web()? {
        return Err(forbidden().into());
    }
    store.delete_team(input.team).web()?;
    Ok(see_other("/"))
}
