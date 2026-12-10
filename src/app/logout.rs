use topcoat::{
    Result,
    context::Cx,
    router::{error::{SeeOther, see_other}, route},
};

use crate::auth::sign_out;

#[route(POST)]
pub async fn submit(cx: &Cx) -> Result<SeeOther> {
    sign_out(cx).await?;
    Ok(see_other("/login"))
}
