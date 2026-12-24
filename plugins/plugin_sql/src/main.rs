//! plugin_sql en PROCESSUS SÉPARÉ (mode "process").
//!
//! Même contrat que la version native (cdylib, voir src/lib.rs) :
//! `AsyncPlugin::execute` reçoit un `ActionContext` sérialisé par IPC et
//! renvoie un `PluginResult`. La logique SQL est partagée dans
//! `plugin_core::db::execute_sql`.
//!
//! Différences avec le mode natif (intérêt pédagogique) :
//!   - processus isolé : un crash SQL (panique, OOM) ne peut pas emporter l'hôte ;
//!   - pool MySQL créé ici (DATABASE_URL transmis par l'hôte, liste blanche) ;
//!   - `execute()` est async : vrai await, aucun `block_on`, aucun thread bloqué ;
//!   - pas d'`AppState` : le plugin ne voit PAS la mémoire de l'hôte.

use async_trait::async_trait;
use plugin_core::ipc::{serve, AsyncPlugin};
use plugin_core::{ActionContext, PluginResult};
use sqlx::mysql::MySqlPoolOptions;
use std::time::Duration;

pub struct PluginSqlProcess {
    pool: sqlx::mysql::MySqlPool,
}

#[async_trait]
impl AsyncPlugin for PluginSqlProcess {
    fn name(&self) -> &'static str { "sql" }

    async fn execute(&self, ctx: ActionContext) -> PluginResult {
        plugin_core::db::execute_sql(&self.pool, &ctx).await
    }
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    let url = std::env::var("DATABASE_URL").map_err(|_| {
        std::io::Error::other("DATABASE_URL absent — ajoutez-le à la liste 'env' du plugin dans config_actions.json")
    })?;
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

    eprintln!("[plugin_sql] pool MySQL prêt ({} connexions max)", max_conn);
    serve(PluginSqlProcess { pool }).await
}