//! Team work: the open work of the signed-in member's teams on every board, and what of
//! it needs a look.

use topcoat::{Result, context::Cx, router::page, view::View};

use crate::ui::{data::Screen, workspace::plain_screen};

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    plain_screen(cx, Screen::Team).await
}
