//! One team: `/t/{team}` shows its boards, its members, and its invite link.

mod board;

use topcoat::{
    Result,
    context::{Cx, context},
    icon::{icon, iconify::iconify_icon},
    router::{
        error::{not_found, redirect},
        module_param, page, query_params,
        request::{headers, uri},
    },
    view::{View, view},
};

use crate::{
    app::teams::{RenameFailed, ResetLink},
    auth::{Web, require_user, store},
    oidc::SignIn,
    ui::{
        board::stat_bar,
        parts::{avatar, board_icon},
        workspace::{chrome, count, page_data},
    },
};

module_param!(pub team);

/// The address people reach this server at, taken from the request.
pub fn origin(cx: &Cx) -> String {
    let header = |name: &str| headers(cx).get(name).and_then(|value| value.to_str().ok());
    let scheme = header("x-forwarded-proto").unwrap_or("http");
    let host = header("x-forwarded-host").or_else(|| header("host")).unwrap_or("localhost");
    format!("{scheme}://{host}")
}

/// Where a team's old address leads after the team was renamed: the same page under the
/// new name. `rest` is what followed the team in the address, like `/navigator-chat/list`.
pub fn moved(cx: &Cx, old: &str, rest: &str) -> Option<topcoat::Error> {
    let team = store(cx).team_by_old_slug(old).ok().flatten()?;
    let query = uri(cx).query().map(|query| format!("?{query}")).unwrap_or_default();
    Some(redirect(format!("{}{rest}{query}", team.url())).into())
}

#[query_params]
struct TeamQuery {
    /// The ticket for a password reset link that was just made, to show it this once.
    reset: Option<String>,
    /// The ticket for a new team name that was turned down, to say why.
    rename: Option<String>,
}

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    let me = require_user(cx).await?;
    let store = store(cx);
    let team = match store.team_by_slug(team(cx)) {
        Ok(team) => team,
        Err(_) => return Err(moved(cx, team(cx), "").unwrap_or_else(|| not_found().into())),
    };
    if !store.is_member(team.id, me.id).web()? {
        return Err(not_found().into());
    }
    let members = store.team_members(team.id).web()?;
    let admin = members.iter().any(|member| member.user.id == me.id && member.admin);
    let only_admin = admin && members.iter().filter(|member| member.admin).count() == 1;
    // Whose password the signed-in member may make a reset link for.
    let mut resettable = Vec::new();
    for member in &members {
        if store.can_reset_password(me.id, member.user.id).web()? {
            resettable.push(member.user.id);
        }
    }
    let sign_in = context::<SignIn>(cx);
    let provider = sign_in.provider_name();
    let sso_group = store.team_sso_group(team.id).web()?;
    if !sign_in.passwords {
        resettable.clear();
    }
    let reset = query_params::<TeamQuery>(cx)
        .ok()
        .and_then(|query| query.reset.clone())
        .and_then(|ticket| store.take_once(me.id, &ticket))
        .and_then(|shown| {
            let (user, code) = shown.split_once(':')?;
            Some(ResetLink { user: user.parse().ok()?, code: code.to_owned() })
        });
    let rename_failed = query_params::<TeamQuery>(cx)
        .ok()
        .and_then(|query| query.rename.clone())
        .and_then(|ticket| store.take_once(me.id, &ticket))
        .and_then(|shown| {
            let (name, message) = shown.split_once('\u{1f}')?;
            Some(RenameFailed { name: name.to_owned(), message: message.to_owned() })
        });
    let reset_url = reset.as_ref().map(|reset| format!("{}/reset?code={}", origin(cx), reset.code));
    let reset_user = reset.map(|reset| reset.user);
    let boards: Vec<_> = store
        .projects_for(me.id)
        .web()?
        .into_iter()
        .filter(|project| project.team_id == team.id)
        .collect();
    let invite = format!("{}/join?invite={}", origin(cx), store.team_invite_code(team.id).web()?);

    let data = page_data(cx).await?;
    let stats = store.board_stats(me.id).web()?;
    // Each board with how its work stands.
    let board_rows: Vec<_> = boards
        .iter()
        .map(|project| {
            let stats = stats.iter().find(|(id, _)| *id == project.id).map(|(_, stats)| *stats).unwrap_or_default();
            (project.clone(), stats)
        })
        .collect();

    let mark: String = team
        .name
        .split_whitespace()
        .filter_map(|word| word.chars().find(|letter| letter.is_alphanumeric()))
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();

    Ok(view! {
        chrome(
            data: &data,
            heading: &team.name,
            <div class="settings page">
                <header class="page-head">
                    <span class="team-mark" aria-hidden="true">(mark)</span>
                    <div class="page-title">
                        <h2>(&team.name)</h2>
                        <p class="muted">
                            (count(boards.len(), "board", "boards"))
                            " · "
                            (count(members.len(), "member", "members"))
                            " · "
                            if admin { "you are an admin" } else { "you are a member" }
                        </p>
                    </div>
                    <a class="btn btn-primary" href=(format!("/new?team={}", team.slug))>
                        icon(data: iconify_icon!("lucide:plus"))
                        "New board"
                    </a>
                </header>

                <section class="sec">
                    <div class="sec-about">
                        <h2>"Boards"</h2>
                        <p>"One board for each service or project. Everyone on the team can open and change all of them."</p>
                    </div>
                    <div class="sec-main">
                        if boards.is_empty() {
                            <p class="muted">"This team has no boards yet."</p>
                        } else {
                            <ul class="rows">
                                for (project, stats) in &board_rows {
                                    let stats = *stats;
                                    let open = stats.backlog + stats.todo + stats.doing;
                                    let color = project.theme.colors.first().map_or("#6366F1", String::as_str);
                                    <li>
                                        <a class="board-row" href=(project.url()) style=(format!("--board: {color}"))>
                                            board_icon(name: &project.icon)
                                            <span class="board-row-main">
                                                <span class="board-row-name">(&project.name)</span>
                                                <span class="key">(&project.key)</span>
                                                if stats.overdue > 0 {
                                                    <span class="chip due due-overdue">(stats.overdue) " overdue"</span>
                                                }
                                            </span>
                                            stat_bar(stats: stats)
                                            <span class="muted board-row-open">
                                                if open == 0 { "Nothing open" } else { (open) " open" }
                                            </span>
                                            icon(data: iconify_icon!("lucide:chevron-right"))
                                        </a>
                                    </li>
                                }
                            </ul>
                        }
                    </div>
                </section>

                <section class="sec">
                    <div class="sec-about">
                        <h2>"Members"</h2>
                        <p>
                            "Members open and change every board of the team. Admins also manage the team itself."
                            if only_admin {
                                " You are its only admin, so you cannot leave. Make someone else an admin first, or delete the team."
                            }
                        </p>
                    </div>
                    <div class="sec-main">
                        if let (Some(reset_user), Some(url)) = (reset_user, &reset_url) {
                            <div class="token-new" role="status">
                                <strong>
                                    "Send this link to "
                                    (members.iter().find(|member| member.user.id == reset_user).map_or("them", |member| member.user.name.as_str()))
                                    ". It is not shown again."
                                </strong>
                                <div class="copy-row">
                                    <input type="text" readonly="" id="reset-link" value=(url) data-select="">
                                    <button class="btn" type="button" data-copy="reset-link">"Copy"</button>
                                </div>
                                <p class="muted">"It lets them set a new password once, within a day, and signs them out everywhere."</p>
                            </div>
                        }
                        <ul class="members rows">
                            for member in &members {
                                let own = member.user.id == me.id;
                                <li>
                                    avatar(user: Some(&member.user))
                                    <span class="who">
                                        <span class="who-name">
                                            <span>(&member.user.name)</span>
                                            if own {
                                                <span class="muted">"you"</span>
                                            }
                                            if member.admin {
                                                <span class="chip">"Admin"</span>
                                            }
                                            if member.via_sso {
                                                <span class="chip" title="On the team through its group at the identity provider">
                                                    icon(data: iconify_icon!("lucide:key-round"))
                                                    "Group"
                                                </span>
                                            }
                                        </span>
                                        <span class="muted">(&member.user.email)</span>
                                    </span>
                                    <span class="row-acts">
                                        if admin && !own {
                                            <form method="post" action="/teams/role">
                                                <input type="hidden" name="team" value=(team.id)>
                                                <input type="hidden" name="user" value=(member.user.id)>
                                                <input type="hidden" name="admin" value=(if member.admin { "false" } else { "true" })>
                                                <button class="btn quiet" type="submit">
                                                    if member.admin {
                                                        "Remove admin"
                                                    } else {
                                                        "Make admin"
                                                    }
                                                </button>
                                            </form>
                                        }
                                        if resettable.contains(&member.user.id) {
                                            <form method="post" action="/teams/reset">
                                                <input type="hidden" name="team" value=(team.id)>
                                                <input type="hidden" name="user" value=(member.user.id)>
                                                <button class="btn quiet" type="submit" title="Make a link that lets them set a new password">
                                                    "Reset password"
                                                </button>
                                            </form>
                                        }
                                        if (admin || own) && !(own && only_admin) {
                                            <form method="post" action="/teams/remove">
                                                <input type="hidden" name="team" value=(team.id)>
                                                <input type="hidden" name="user" value=(member.user.id)>
                                                <button
                                                    class="btn quiet danger"
                                                    type="submit"
                                                    data-confirm=(if own {
                                                        format!("Leave {}? You lose access to its boards.", team.name)
                                                    } else {
                                                        format!("Remove {} from {}?", member.user.name, team.name)
                                                    })
                                                >
                                                    if own {
                                                        "Leave"
                                                    } else {
                                                        "Remove"
                                                    }
                                                </button>
                                            </form>
                                        }
                                    </span>
                                </li>
                            }
                        </ul>
                    </div>
                </section>

                <section class="sec">
                    <div class="sec-about">
                        <h2>"Invite people"</h2>
                        <p>"Anyone with this link can join the team. New people create an account, and people who already have one confirm."</p>
                    </div>
                    <div class="sec-main">
                        <label class="field" for="invite-link">"Invite link"</label>
                        <div class="copy-row">
                            <input type="text" readonly="" id="invite-link" value=(&invite) data-select="">
                            <button class="btn" type="button" data-copy="invite-link">"Copy"</button>
                        </div>
                        if admin {
                            <form class="sec-note" method="post" action="/teams/invite">
                                <input type="hidden" name="team" value=(team.id)>
                                <span class="muted">"Shared it too widely?"</span>
                                <button
                                    class="btn quiet"
                                    type="submit"
                                    data-confirm="Make a new invite link? The current one stops working."
                                >
                                    "Make a new link"
                                </button>
                            </form>
                        }
                    </div>
                </section>

                if let Some(provider) = provider {
                    <section class="sec" id="sso-group">
                        <div class="sec-about">
                            <h2>"Sign-in group"</h2>
                            <p>
                                "People in this group at " (provider) " join the team when they sign in, and leave it when they are no longer in the group. People who joined with the invite link stay either way."
                            </p>
                        </div>
                        <div class="sec-main">
                            if admin {
                                <form class="inline-form" method="post" action="/teams/sso-group">
                                    <input type="hidden" name="team" value=(team.id)>
                                    <label>
                                        "Group at " (provider)
                                        <input type="text" name="group" maxlength="200" placeholder="No group" value=(sso_group.as_deref())>
                                    </label>
                                    <button class="btn" type="submit">"Save"</button>
                                </form>
                                <p class="muted sec-hint">
                                    "Write the group as " (provider) " sends it, with its whole path if it has one, like engineering/platform. Leave it empty to stop following a group. A change takes effect as each person next signs in."
                                </p>
                            } else if let Some(group) = &sso_group {
                                <p>"This team follows the group " <code>(group)</code> "."</p>
                            } else {
                                <p class="muted">"This team follows no group. An admin of the team can name one."</p>
                            }
                        </div>
                    </section>
                }

                if admin {
                    <section class="sec" id="name">
                        <div class="sec-about">
                            <h2>"Team name"</h2>
                            <p>"Renaming the team updates its address and board links. Old links redirect to the new address."</p>
                        </div>
                        <div class="sec-main">
                            <form class="inline-form" method="post" action="/teams/rename">
                                <input type="hidden" name="team" value=(team.id)>
                                <label>
                                    "Name"
                                    <input
                                        type="text"
                                        name="name"
                                        required=""
                                        pattern=".*\\S.*"
                                        title="A name needs at least one letter or number."
                                        maxlength="60"
                                        value=(rename_failed.as_ref().map_or(team.name.as_str(), |failed| failed.name.as_str()))
                                    >
                                </label>
                                <button class="btn" type="submit">"Save"</button>
                            </form>
                            if let Some(failed) = &rename_failed {
                                <p class="form-error" role="alert">(&failed.message) " The team is still called " (&team.name) "."</p>
                            }
                        </div>
                    </section>

                    <section class="sec sec-danger">
                        <div class="sec-about">
                            <h2>"Delete team"</h2>
                            <p>"Deletes its boards and every work item on them, for everyone. This cannot be undone."</p>
                        </div>
                        <div class="sec-main">
                            <form method="post" action="/teams/delete">
                                <input type="hidden" name="team" value=(team.id)>
                                <button
                                    class="btn danger"
                                    type="submit"
                                    data-confirm=(format!(
                                        "Delete the team {} with its {}? This cannot be undone.",
                                        team.name,
                                        count(boards.len(), "board", "boards")
                                    ))
                                >
                                    "Delete this team"
                                </button>
                            </form>
                        </div>
                    </section>
                }
            </div>
        )
    })
}
