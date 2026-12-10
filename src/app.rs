mod activity;
mod home;
mod join;
mod login;
mod logout;
mod new;
mod oidc;
mod reset;
mod s;
mod settings;
pub(crate) mod t;
mod teams;
mod work;

use topcoat::{
    Result,
    asset::{AssetBundle, RouterBuilderAssetExt, asset},
    context::Cx,
    cookie::CookieLayer,
    font::{Font, font},
    router::{
        RouterBuilder, RouterBuilderDiscoverExt, Slot, StatusCode,
        error::{ForbiddenError, NotFoundError, redirect},
        layout, module_router, page,
    },
    runtime::RuntimeLayer,
    view::{View, error_boundary, view},
};

use crate::{
    auth::{Web, appearance, current_user, store},
    ui::{data::Screen, workspace::plain_screen},
};

/// The interface font, served from this application so every machine draws the same page.
const INTER: Font = font! {
    "Inter",
    @font-face {
        src: url(asset!("assets/fonts/inter-latin-wght-normal.woff2")) format("woff2") tech("variations");
        font-weight: 100 900;
        font-display: swap;
    }
};

/// Builds the application's router.
pub fn router() -> RouterBuilder {
    module_router!()
        // Procedures, shards, and routes with explicit paths.
        .discover()
        .assets(AssetBundle::load().unwrap())
        .layer(CookieLayer::new())
        // Register the runtime after the application layers so rerenders use them too.
        .layer(RuntimeLayer::new())
}

#[layout]
async fn root(cx: &Cx, slot: Slot<'_>) -> Result<impl View> {
    // Light or dark is the person's own choice, the same on every page.
    let tone = format!("tone-{}", appearance(cx).await?.as_str());
    Ok(view! {
        <!DOCTYPE html>
        <html lang="en" class=(tone)>
            <head>
                <meta charset="utf-8">
                <meta name="viewport" content="width=device-width, initial-scale=1">
                <title>"Bitop Kanban"</title>
                <link rel="icon" href=(asset!("assets/icon.svg"))>
                topcoat::font::link(font: INTER)
                <link rel="stylesheet" href=(asset!("assets/app.css"))>
                topcoat::runtime::script()
                topcoat::dev::script()
                <script defer="" src=(asset!("assets/app.js"))></script>
            </head>
            <body>
                error_boundary(
                    fallback: |error| {
                        let (status, title, text) = if error.downcast_ref::<NotFoundError>().is_some() {
                            (
                                StatusCode::NOT_FOUND,
                                "Nothing is here",
                                "This page does not exist, or it belongs to a team you are not on.",
                            )
                        } else if error.downcast_ref::<ForbiddenError>().is_some() {
                            (
                                StatusCode::FORBIDDEN,
                                "You cannot do that",
                                "Only an admin of the team can. Ask one of them.",
                            )
                        } else {
                            // Redirects, rewrites, and real failures go on as they are.
                            return Err(error);
                        };
                        Ok(view! {
                            (status)
                            <main class="auth">
                                <div class="auth-card error-card">
                                    <p class="error-code">(status.as_u16())</p>
                                    <h1>(title)</h1>
                                    <p class="auth-hint">(text)</p>
                                    <a class="btn btn-primary" href="/">"All boards"</a>
                                </div>
                            </main>
                        })
                    },
                    (slot)
                )
            </body>
        </html>
    })
}

/// The first screen: every board the member can open, team by team. Before that,
/// first-run setup or sign-in.
#[page]
async fn index(cx: &Cx) -> Result<impl View> {
    if store(cx).user_count().web()? == 0 {
        return Err(redirect("/join").into());
    }
    if current_user(cx).await?.is_none() {
        return Err(redirect("/login").into());
    }
    plain_screen(cx, Screen::Overview).await
}
