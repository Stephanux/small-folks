//! Runtime tokio + pool MySQL PROPRES À CHAQUE PLUGIN.
//!
//! Pourquoi : chaque `.so` embarque sa propre copie statique de tokio et de
//! parking_lot. Utiliser `state.handle.block_on` / `state.pool` (créés par le
//! binaire principal) mélange deux copies sur les mêmes verrous (timer, IO driver)
//! → perte de réveil → blocage dès qu'il y a plusieurs requêtes en parallèle.
//!
//! Ce module est compilé DANS chaque plugin : chacun obtient donc son runtime
//! et son pool, entièrement isolés du binaire principal (même principe que
//! plugin_mongo / plugin_health).

use crate::{named_to_positional, ActionContext, PluginResult};
use sqlx::mysql::{MySqlPool, MySqlPoolOptions};
use std::sync::OnceLock;
use std::time::Duration;
use tokio::runtime::{Builder, Runtime};

pub struct SqlContext {
    pub rt:   Runtime,
    pub pool: MySqlPool,
}

static CTX: OnceLock<Result<SqlContext, String>> = OnceLock::new();

/// Renvoie le contexte SQL du plugin (créé au premier appel, thread-safe).
pub fn sql_ctx() -> Result<&'static SqlContext, String> {
    CTX.get_or_init(build).as_ref().map_err(|e| e.clone())
}

fn build() -> Result<SqlContext, String> {
    let url = std::env::var("DATABASE_URL")
        .map_err(|_| "DATABASE_URL absent de l'environnement (.env)".to_string())?;

    let max_conn: u32 = std::env::var("PLUGIN_DB_MAX_CONNECTIONS")
        .ok().and_then(|v| v.parse().ok()).unwrap_or(5);

    let rt = Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("plugin-sql-rt")
        .enable_all()
        .build()
        .map_err(|e| format!("Runtime tokio du plugin : {e}"))?;

    let pool = rt.block_on(async {
        MySqlPoolOptions::new()
            .max_connections(max_conn)
            .acquire_timeout(Duration::from_secs(5))
            .after_connect(|conn, _meta| Box::pin(async move {
                sqlx::query("SET NAMES utf8mb4").execute(&mut *conn).await?;
                Ok(())
            }))
            .connect(&url)
            .await
    }).map_err(|e| format!("Connexion MySQL du plugin : {e}"))?;

    Ok(SqlContext { rt, pool })
}

/// Logique SQL partagée entre les DEUX déploiements de plugin_sql :
///   - mode natif    (cdylib)    : `src/lib.rs` l'appelle via `rt.block_on(...)` ;
///   - mode processus (binaire) : `src/main.rs` l'appelle directement en async.
/// Même contrat (ActionContext → PluginResult), seul le déploiement change.
pub async fn execute_sql(pool: &MySqlPool, ctx: &ActionContext) -> PluginResult {
    use serde_json::{json, Map, Value};
    use sqlx::{Column, Row};

    // Convertit les paramètres nommés ":param" en "?" pour sqlx
    // et collecte les valeurs dans l'ordre d'apparition
    let (sql_prepared, param_values) = named_to_positional(&ctx.sql, &ctx.params);
    let has_resources = !ctx.data_resources.is_empty();

    // ── Requête principale ────────────────────────────────────────────────────
    let mut query = sqlx::query(&sql_prepared);
    for val in &param_values {
        query = query.bind(val);
    }

    let sql_upper = ctx.sql.trim().to_uppercase();

    if sql_upper.starts_with("SELECT") {
        let rows = match query.fetch_all(pool).await {
            Ok(r)  => r,
            Err(e) => return PluginResult::Error(e.to_string()),
        };

        let data: Vec<Value> = rows.iter().map(|row| {
            let mut obj = Map::new();
            for (i, col) in row.columns().iter().enumerate() {
                let val: Option<String> = row.try_get(i).ok();
                obj.insert(
                    col.name().to_string(),
                    val.map(Value::String).unwrap_or(Value::Null),
                );
            }
            Value::Object(obj)
        }).collect();

        // ── Sans ressources → retour simple (tableGeneric, etc.) ──────────────
        if !has_resources {
            return PluginResult::Data(Value::Array(data));
        }

        // ── Avec ressources → on exécute les sql_resources ────────────────────
        // resources : { "code_countries": [["FR","France"], ...] }
        let mut resources: Map<String, Value> = Map::new();

        for (field_name, resource_name) in &ctx.data_resources {
            // Trouver le SQL associé à ce nom de ressource
            let sql_res = match ctx.sql_resources.get(resource_name) {
                Some(s) => s.clone(),
                None    => {
                    eprintln!("[plugin_sql] sql_resources manquant pour '{}'", resource_name);
                    continue;
                }
            };

            let res_rows = match sqlx::query(&sql_res)
                .fetch_all(pool)
                .await
            {
                Ok(r)  => r,
                Err(e) => {
                    eprintln!("[plugin_sql] Erreur ressource '{}' : {}", resource_name, e);
                    continue;
                }
            };

            // Prend les deux premières colonnes : [valeur, label]
            // Si une seule colonne : valeur = label
            // Récupère la valeur courante du champ dans le premier enregistrement
            // pour pré-calculer le flag selected (évite ../value en Handlebars)
            let current_value = data.first()
                .and_then(|row| row.get(field_name.as_str()))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            let pairs: Vec<Value> = res_rows.iter().map(|row| {
                let col0: Option<String> = row.try_get(0).ok();
                let col1: Option<String> = row.try_get(1).ok();
                let val   = col0.clone().unwrap_or_default();
                let label = col1.unwrap_or_else(|| col0.clone().unwrap_or_default());
                // selected = true si la valeur de l'option correspond
                // à la valeur courante du champ dans les données
                json!({
                    "val":      val.clone(),
                    "label":    label,
                    "selected": val == current_value && !current_value.is_empty(),
                })
            }).collect();

            resources.insert(field_name.clone(), Value::Array(pairs));
        }

        // Construire le tableau data enrichi avec le flag fullwidth
        // pour chaque champ — le template peut faire {{#if fullwidth}}
        // sans avoir à remonter dans le contexte parent (limitation Handlebars Rust)
        let fullwidth_set: std::collections::HashSet<&String> =
            ctx.form_fullwidth_fields.iter().collect();

        let data_with_meta: Vec<Value> = data.into_iter().map(|row| {
            if let Value::Object(obj) = row {
                // Pour chaque record, construire la liste des champs
                // avec leur valeur et leur flag fullwidth
                let fields: Vec<Value> = obj.into_iter().map(|(k, v)| {
                    json!({
                        "key":       k.clone(),
                        "value":     v,
                        "fullwidth": fullwidth_set.contains(&k),
                    })
                }).collect();
                json!({ "fields": fields })
            } else {
                row
            }
        }).collect();
        // Structure finale : { data: [...], resources: { field: [[val,lbl],...] } }
        PluginResult::Data(json!({
            "data":      data_with_meta,
            "resources": resources,
            "form_action": ctx.form_action.clone().unwrap_or_default(),
            "form_columns": ctx.form_columns,
        }))

    } else {
        // ── Écriture (INSERT / UPDATE / DELETE) ──────────────────────────────
        match query.execute(pool).await {
            Ok(result) => PluginResult::Data(json!({
                "rows_affected":  result.rows_affected(),
                "last_insert_id": result.last_insert_id(),
            })),
            Err(e) => PluginResult::Error(e.to_string()),
        }
    }
}
