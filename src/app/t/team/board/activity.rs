use topcoat::{Result, context::Cx, router::page, view::View};

use crate::ui::{data::Screen, workspace::space_screen};

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    space_screen(cx, Screen::Activity, super::super::team(cx), super::board(cx)).await
}
