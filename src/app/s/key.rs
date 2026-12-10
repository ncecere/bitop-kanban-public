use topcoat::{
    Result,
    context::Cx,
    router::{error::redirect, module_param, page},
};

use crate::auth::{Web, require_user, store};

module_param!(pub key);

/// Sends an old address to where the board lives now.
#[page]
pub async fn page(cx: &Cx) -> Result<()> {
    require_user(cx).await?;
    let project = store(cx).project_by_key(key(cx)).web()?;
    Err(redirect(project.url()).into())
}
