//! Activity: what changed lately on every board the signed-in member can open.

use topcoat::{Result, context::Cx, router::page, view::View};

use crate::ui::{data::Screen, workspace::plain_screen};

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    plain_screen(cx, Screen::Feed).await
}
