use zinne_core::graphql_schema::Schema;

pub fn schema() -> Schema {
    zinne_graphql::parse_sdl(include_str!("schema.graphql")).unwrap()
}
