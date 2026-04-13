use fydb_protocol::{HandshakeResponse41, SQLSTATE_ACCESS_DENIED};
use fydb_storage::{Catalog, verify_mysql_native_password_auth_response};

use crate::protocol_error::ProtocolError;

const SQLSTATE_UNKNOWN_DATABASE: &str = "42000";

#[derive(Debug, Clone)]
pub struct AuthenticatedSession {
    pub username: String,
    pub schema: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct AuthService;

impl AuthService {
    pub fn authenticate(
        &self,
        login: &HandshakeResponse41,
        catalog: &Catalog,
        auth_plugin_data: &[u8],
    ) -> Result<AuthenticatedSession, ProtocolError> {
        let Ok(account) = catalog.get_user(&login.username) else {
            return Err(ProtocolError::new(
                1045,
                SQLSTATE_ACCESS_DENIED,
                format!("Access denied for user '{}'", login.username),
            ));
        };

        if let Some(schema) = &login.database {
            if !catalog.database_exists(schema) {
                return Err(ProtocolError::new(
                    1049,
                    SQLSTATE_UNKNOWN_DATABASE,
                    format!("Unknown database '{}'", schema),
                ));
            }
        }
        let login_database = login.database.as_ref().map(|d| d.to_ascii_lowercase());

        if !verify_mysql_native_password_auth_response(
            &account.password_verifier,
            auth_plugin_data,
            &login.auth_response,
        ) {
            return Err(ProtocolError::new(
                1045,
                SQLSTATE_ACCESS_DENIED,
                format!("Access denied for user '{}'", login.username),
            ));
        }

        Ok(AuthenticatedSession {
            username: account.username,
            schema: login_database,
        })
    }
}

#[cfg(test)]
mod tests {
    use fydb_protocol::HandshakeResponse41;
    use fydb_storage::Catalog;

    use super::AuthService;

    #[test]
    fn bootstrap_user_can_authenticate() {
        let auth = AuthService;
        let seed = b"0123456789abcdefghij";
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_user("root", "test-root-password", true)
            .expect("root user should be created");
        let login = HandshakeResponse41::bootstrap(
            "root",
            "test-root-password",
            Some("system".to_string()),
            seed,
        );
        let session = auth
            .authenticate(&login, &catalog, seed)
            .expect("root should authenticate");
        assert_eq!(session.username, "root");
    }

    #[test]
    fn created_catalog_user_can_authenticate() {
        let auth = AuthService;
        let seed = b"0123456789abcdefghij";
        let mut catalog = Catalog::bootstrap();
        catalog
            .create_user("alice", "secret", false)
            .expect("catalog user should be created");
        let login = HandshakeResponse41::bootstrap("alice", "secret", None, seed);
        let session = auth
            .authenticate(&login, &catalog, seed)
            .expect("created user should authenticate");
        assert_eq!(session.username, "alice");
    }
}
