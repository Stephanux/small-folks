//! plugin_auth en PROCESSUS SÉPARÉ (mode "process").
//!
//! Même contrat que la version native (cdylib, voir src/lib.rs), deux
//! différences majeures (intérêt pédagogique) :
//!
//!   1. pas d'`AppState` → pas de cache de sessions. C'est le DISPATCHER qui
//!      insère la session sur `AuthSuccess` et la retire sur `AuthLogout`
//!      (voir src/dispatcher.rs, méthode `finish`) ;
//!   2. l'opération "me" dépend des sessions : le dispatcher la répond
//!      lui-même (parité stricte avec la version native).
//!
//! Le processus est isolé : crash ou fuite mémoire ici ne touchent pas l'hôte.

use async_trait::async_trait;
use plugin_core::ipc::{serve, AsyncPlugin};
use plugin_core::{named_to_positional, ActionContext, PluginResult};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::mysql::MySqlPoolOptions;
use sqlx::{Column, Row};
use std::collections::HashMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub struct PluginAuthProcess {
    pool:        sqlx::mysql::MySqlPool,
    /// Secret de signature des JWT : OBLIGATOIRE (lu au démarrage, voir main()).
    jwt_secret:  String,
    /// Durée de vie de la session / du JWT, en secondes.
    session_ttl: u64,
}

// ── Structure JWT claims (identique à la version native) ────────────────────
#[derive(Debug, Serialize, Deserialize)]
struct JwtClaims {
    sub:      String,   // login de l'utilisateur
    id:       i64,
    name:     String,
    function: String,
    iat:      u64,
    exp:      u64,
}

#[async_trait]
impl AsyncPlugin for PluginAuthProcess {
    fn name(&self) -> &'static str { "auth" }

    async fn execute(&self, ctx: ActionContext) -> PluginResult {
        match ctx.operation.as_str() {
            "login"  => do_login(self, &ctx).await,
            "logout" => do_logout(&ctx),
            // Le dispatcher répond à "me" en mode processus : le cache de
            // sessions vit dans l'hôte, inaccessible depuis ce processus.
            "me"     => PluginResult::Error(
                "opération 'me' servie par le dispatcher en mode processus".into()),
            other    => PluginResult::Error(
                format!("Opération auth inconnue : '{}'", other)),
        }
    }
}

// ── LOGIN ───────────────────────────────────────────────────────────────────

async fn do_login(auth: &PluginAuthProcess, ctx: &ActionContext) -> PluginResult {
    let login = ctx.params.get("login").cloned().unwrap_or_default();
    let mdp   = ctx.params.get("mdp").cloned().unwrap_or_default();
    let next  = ctx.params.get("next").cloned().unwrap_or_default();

    if login.is_empty() || mdp.is_empty() {
        return PluginResult::AuthError("Login et mot de passe requis".into());
    }

    // La requête SQL vient de config_actions.json
    if ctx.sql.trim().is_empty() {
        return PluginResult::AuthError(
            "Champ 'sql' manquant dans config_actions.json pour l'action login".into()
        );
    }

    let (sql_prepared, param_values) = named_to_positional(&ctx.sql, &ctx.params);

    let session_ttl = auth.session_ttl;
    let jwt_secret  = &auth.jwt_secret;

    let row = {
        let mut query = sqlx::query(&sql_prepared);
        for val in &param_values {
            query = query.bind(val);
        }
        query.fetch_optional(&auth.pool).await
    };

    match row {
        Err(e) => PluginResult::AuthError(format!("Erreur base de données : {}", e)),
        Ok(None) => PluginResult::AuthError("Identifiants incorrects".into()),
        Ok(Some(row)) => {
            // ── Lecture des colonnes par alias ────────────────────────────────
            let cols: HashMap<String, String> = row.columns().iter()
                .enumerate()
                .map(|(i, col)| {
                    let val: Option<String> = row.try_get(i).ok();
                    (col.name().to_string(), val.unwrap_or_default())
                })
                .collect();

            let id_str = cols.get("id")
                .or_else(|| cols.get("id_users"))
                .or_else(|| cols.get("id_user"))
                .cloned()
                .unwrap_or_default();
            let id: i64 = id_str.parse().unwrap_or(0);

            let name = cols.get("name").cloned().unwrap_or_default();

            let first_name = cols.get("first_name")
                .or_else(|| cols.get("firstName"))
                .or_else(|| cols.get("firstname"))
                .cloned()
                .unwrap_or_default();

            let login_str = cols.get("login").cloned().unwrap_or(login.clone());

            let function = cols.get("function")
                .or_else(|| cols.get("role"))
                .cloned()
                .unwrap_or_default();

            let office = cols.get("office")
                .or_else(|| cols.get("department"))
                .cloned()
                .unwrap_or_default();

            let now        = now_secs();
            let expires_at = now + session_ttl;
            let session_id = Uuid::new_v4().to_string();

            // PAS d'insertion de session ici : le cache de sessions vit dans
            // l'hôte. Le dispatcher le crée à partir de AuthSuccess.

            let claims = JwtClaims {
                sub:      login_str.clone(),
                id,
                name:     format!("{} {}", first_name, name),
                function: function.clone(),
                iat:      now,
                exp:      expires_at,
            };

            let jwt = match jsonwebtoken::encode(
                &jsonwebtoken::Header::default(),
                &claims,
                &jsonwebtoken::EncodingKey::from_secret(jwt_secret.as_bytes()),
            ) {
                Ok(t)  => t,
                Err(e) => return PluginResult::AuthError(
                    format!("Erreur génération JWT : {}", e)
                ),
            };

            let user_json = json!({
                "id":         id,
                "login":      login_str,
                "name":       name,
                "first_name": first_name,
                "function":   function,
                "office":     office,
            });

            PluginResult::AuthSuccess {
                session_id,
                jwt,
                redirect_to: next,
                user: user_json,
            }
        }
    }
}

// ── LOGOUT ──────────────────────────────────────────────────────────────────

fn do_logout(ctx: &ActionContext) -> PluginResult {
    // La suppression de session est faite par le dispatcher (il lit les sessions).
    let redirect = ctx.redirect_to.clone()
        .unwrap_or_else(|| "/login".to_string());
    PluginResult::AuthLogout { redirect_to: redirect }
}

// ── Helpers ─────────────────────────────────────────────────────────────────

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let url = std::env::var("DATABASE_URL").map_err(|_| {
        std::io::Error::other("DATABASE_URL absent — ajoutez-le à la liste 'env' du plugin dans config_actions.json")
    })?;

    // Secret JWT OBLIGATOIRE, sans valeur de repli : si la variable manque dans la
    // liste blanche 'env' du plugin, on refuse de démarrer plutôt que de signer
    // avec un secret connu de tous. (Le superviseur de l'hôte relancera le plugin
    // et l'erreur restera visible dans le journal.)
    let jwt_secret = std::env::var("JWT_SECRET")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| std::io::Error::other(
            "JWT_SECRET absent ou vide — ajoutez-le à la liste 'env' du plugin auth \
             dans config_actions.json et définissez-le dans .env"))?;

    // Même variable que celle lue par le dispatcher (cookies) : à garder dans la
    // liste 'env' pour que le 'exp' du JWT et la durée de session coïncident.
    let session_ttl: u64 = std::env::var("SESSION_TTL_SECONDS")
        .ok().and_then(|v| v.parse().ok()).unwrap_or(3600);
    let max_conn: u32 = std::env::var("PLUGIN_DB_MAX_CONNECTIONS")
        .ok().and_then(|v| v.parse().ok()).unwrap_or(5);

    // Connexion échouée → le processus sort, le superviseur de l'hôte le
    // relancera avec backoff (100 ms → 5 s).
    let pool = MySqlPoolOptions::new()
        .max_connections(max_conn)
        .acquire_timeout(Duration::from_secs(5))
        .after_connect(|conn, _meta| Box::pin(async move {
            sqlx::query("SET NAMES utf8mb4").execute(&mut *conn).await?;
            Ok(())
        }))
        .connect(&url)
        .await
        .map_err(|e| std::io::Error::other(format!("Connexion MySQL : {}", e)))?;

    eprintln!("[plugin_auth] pool MySQL prêt ({} connexions max)", max_conn);
    serve(PluginAuthProcess { pool, jwt_secret, session_ttl }).await
}