use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub enum Literal {
    Null,
    Boolean(bool),
    Integer(i64),
    Number(f64),
    String(String),
    #[schema(no_recursion)]
    Array(Vec<Literal>),
    #[schema(no_recursion)]
    Object(BTreeMap<String, Literal>),
}
