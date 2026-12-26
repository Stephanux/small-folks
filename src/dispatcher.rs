use handlebars::{DirectorySourceOptionsBuilder, Handlebars};
use crate::app_security::{sanitize_header, sanitize_html, sanitize_log, sanitize_redirect};
use plugin_core::{ActionContext, AppState, Plugin, PluginResult, SessionUser};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tide::{Request, Response};

/// Affichage du JSON envoyé aux templates, activé par SF_DEBUG_DATA=1 (ou true).
/// Lu une seule fois, au premier rendu : à n'activer qu'en développement,
/// la sortie peut dépasser 20 Ko par requête et ralentir le serveur.
fn debug_data_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var("SF_DEBUG_DATA")
            .map(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes"))
            .unwrap_or(false)
    })
}

/// Structure d'une action dans config_actions.json
fn default_form_columns() -> u8 { 1 }
fn default_row_link_col() -> u8 { 1 }

/// Option statique d'un select déclaré dans fields_meta
#[derive(Debug, Deserialize, Clone)]
pub struct FieldOption { pub val: String, pub label: String }

/// Métadonnées d'affichage d'un champ de formulaire (clé `fields_meta`)
#[derive(Debug, Deserialize, Clone, Default)]
pub struct FieldMeta {
    pub label: Option<String>,
    /// text | number | date | email | password | textarea | file
    #[serde(default, rename = "type")]
    pub input_type: Option<String>,
    #[serde(default)] pub fullwidth: bool,
    #[serde(default)] pub readonly:  bool,
    /// Select statique (prioritaire seulement si data_resources ne définit pas le champ)
    #[serde(default)] pub options: Vec<FieldOption>,
}

/// Champ déclaré directement dans la config (formulaire sans SQL) : clé `fields`
#[derive(Debug, Deserialize, Clone)]
pub struct FieldDef {
    pub name: String,
    #[serde(default)] pub value: String,
    #[serde(flatten)] pub meta: FieldMeta,
}

/// Structure d'une action dans config_actions.json
#[derive(Debug, Deserialize, Clone)]
pub struct ActionConfig {
    pub plugin:       Option<String>,
    /// Mode d'exécution du plugin POUR CETTE ROUTE : "native" ou "process".
    /// Surcharge le "mode" de la section "plugins". main.rs renseigne toujours
    /// ce champ au démarrage (route > section "plugins" > "native").
    #[serde(default)]
    pub mode:         Option<String>,
    // SQL
    pub sql:          Option<String>,
    // MongoDB
    pub collection:   Option<String>,
    pub filter:       Option<String>,
    pub operation:    Option<String>,
    // Upload
    pub upload_dir:   Option<String>,
    pub allowed_mime: Option<String>,
    pub max_size_mb:  Option<String>,
    /// Nom du champ fichier dans le formulaire multipart (plugin_sql_upload)
    #[serde(default)]
    pub upload_field: String,
    /// Requête INSERT pour la table uploads (plugin_sql_upload)
    /// Si vide → pas d'INSERT dans uploads
    #[serde(default)]
    pub sql_upload:   String,
    // Ressources pour listes déroulantes
    // data_resources : { "nom_colonne": "nom_ressource" }
    #[serde(default)]
    pub data_resources: std::collections::HashMap<String, String>,
    // sql_resources : { "nom_ressource": "SELECT ..." }
    #[serde(default)]
    pub sql_resources:  std::collections::HashMap<String, String>,

    // Rendu
    pub view:         Option<String>,
    pub return_type:  Option<String>,
    pub redirect_to:  Option<String>,
    /// Si true : exige un cookie session_id valide avant d'exécuter le plugin
    #[serde(default)]
    pub auth:         bool,
    /// Rôles autorisés (valeur du champ `function` de l'utilisateur). Vide = tous les
    /// utilisateurs authentifiés. Non vide : implique `auth: true`, sinon 403.
    #[serde(default)]
    pub roles:        Vec<String>,
    #[serde(default)]
    pub form_action: Option<String>,   // ← nouveau action a placer dans l'attribut du même nom du formulaire.
    #[serde(default = "default_form_columns")]
    pub form_columns: u8,
    // Champs qui occupent toute la largeur même en mode 2 colonnes
    #[serde(default)]
    pub form_fullwidth_fields: Vec<String>,
     /// URL de base pour le lien sur une colonne de tableGeneric (ex: "/view/animal")
    pub row_link:     Option<String>,
    /// Index de la colonne qui porte le lien (défaut : 1)
    #[serde(default = "default_row_link_col")]
    pub row_link_col: u8,
    /// Métadonnées d'affichage par champ : { "col": { label, type, fullwidth, readonly, options } }
    #[serde(default)]
    pub fields_meta: HashMap<String, FieldMeta>,
    /// Formulaire sans plugin : liste ordonnée de champs (voir FieldDef)
    #[serde(default)]
    pub fields: Vec<FieldDef>,
}


/// Configuration d'un plugin dans la section "plugins" de config_actions.json :
///
/// ```json
/// "plugins": {
///   "sql": { "mode": "process", "bin": "./target/release/plugin_sql",
///            "env": ["DATABASE_URL"] }
/// }
/// ```
#[derive(Debug, Deserialize)]
pub struct PluginConfig {
    /// "native" (défaut) : la bibliothèque `.so` est chargée dans l'hôte.
    /// "process"         : le binaire `bin` est lancé en processus séparé.
    #[serde(default = "default_plugin_mode")]
    pub mode: String,
    /// Chemin du binaire — obligatoire en mode "process".
    #[serde(default)]
    pub bin: Option<String>,
    /// Liste blanche des variables d'environnement transmises au plugin
    /// (le reste de l'environnement de l'hôte lui est coupé).
    #[serde(default)]
    pub env: Vec<String>,
    /// Nombre maximal d'appels simultanés vers ce plugin.
    #[serde(default = "default_max_conns")]
    pub max_conns: usize,
    /// Délai maximal d'un appel, en secondes.
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
}

fn default_plugin_mode() -> String { "native".to_string() }
fn default_max_conns() -> usize { 8 }
fn default_timeout_secs() -> u64 { 10 }

/// Backend d'exécution d'un plugin : la bibliothèque `.so` chargée dans
/// l'hôte (mode natif) ou un processus séparé supervisé (mode processus).
/// Les backends sont indexés par "<nom>:<mode>" (ex. "sql:native", "sql:process") :
/// un même plugin peut ainsi exister dans les deux modes (surcharge par route).
pub enum Backend {
    Native(Arc<dyn Plugin>),
    Process(Arc<plugin_core::client::ManagedPlugin>),
}

pub struct Dispatcher {
    config:   HashMap<String, ActionConfig>,
    backends: HashMap<String, Backend>,
    hbs:      Arc<Handlebars<'static>>,
}

impl Dispatcher {
    pub fn new(
        config:        HashMap<String, ActionConfig>,
        backends:      HashMap<String, Backend>,
        templates_dir: &str,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let mut hbs = Handlebars::new();
        let opts = DirectorySourceOptionsBuilder::default()
            .tpl_extension(".hbs")
            .build()
            .unwrap();
        hbs.register_templates_directory(templates_dir, opts)?;
        hbs.set_strict_mode(false);

        // ── Enregistrement des helpers Handlebars ──────────────────────────────
        // Tous les helpers sont définis dans src/helpers_hbs.rs
        crate::helpers_hbs::register_all(&mut hbs);



        println!("Templates Handlebars chargés depuis : {}", templates_dir);
        Ok(Self { config, backends, hbs: Arc::new(hbs) })
    }

    pub async fn handle(&self, mut req: Request<AppState>) -> tide::Result {
        let method = req.method().to_string().to_uppercase();
        let path   = req.url().path().to_string();

        let (action, url_params) = match self.resolve_action(&method, &path) {
            Some(r) => r,
            None    => return self.render_error(404,
                &format!("Route introuvable : {} {}", method, path)),
        };

        // ── Collecte des paramètres ───────────────────────────────────────────
        let mut params: HashMap<String, String> = url_params;
        for (k, v) in req.url().query_pairs() {
            params.insert(k.to_string(), v.to_string());
        }

        // ── Cookie session_id → injecté dans params pour plugin_auth ─────────
        if let Some(cookie) = req.cookie("session_id") {
            params.insert("session_id".to_string(), cookie.value().to_string());
        }

        // ── Lecture Content-Type et body ──────────────────────────────────────
        let content_type = req
            .content_type()
            .map(|m| m.to_string())
            .unwrap_or_default();

        let body_bytes: Vec<u8> = if content_type.contains("multipart/form-data") {
            req.body_bytes().await.unwrap_or_default()
        } else if matches!(method.as_str(), "POST" | "PUT" | "PATCH") {
            if content_type.contains("application/json") {
                let raw = req.body_bytes().await.unwrap_or_default();
                if let Ok(val) = serde_json::from_slice::<serde_json::Value>(&raw) {
                    if let Some(obj) = val.as_object() {
                        for (k, v) in obj {
                            let s = match v {
                                serde_json::Value::String(s) => s.clone(),
                                other => other.to_string(),
                            };
                            params.insert(k.clone(), s);
                        }
                    }
                }
                Vec::new()
            } else {
                let body_str = req.body_string().await.unwrap_or_default();
                for pair in body_str.split('&') {
                    let mut parts = pair.splitn(2, '=');
                    if let (Some(k), Some(v)) = (parts.next(), parts.next()) {
                        params.insert(urlencoding_decode(k), urlencoding_decode(v));
                    }
                }
                Vec::new()
            }
        } else {
            Vec::new()
        };

        let upload_dir = action.upload_dir.clone()
            .unwrap_or_else(|| std::env::var("UPLOAD_DIR")
                .unwrap_or_else(|_| "./uploads".to_string()));

        let ctx = ActionContext {
            sql:          action.sql.clone().unwrap_or_default(),
            collection:   action.collection.clone().unwrap_or_default(),
            filter:       action.filter.clone().unwrap_or_else(|| "{}".to_string()),
            operation:    action.operation.clone().unwrap_or_else(|| "find".to_string()),
            upload_dir,
            upload_field:  action.upload_field.clone(),
            sql_upload:    action.sql_upload.clone(),
            row_link:      action.row_link.clone(),
            row_link_col:  action.row_link_col,
            allowed_mime: action.allowed_mime.clone()
                .unwrap_or_else(|| "image/jpeg,image/png,application/pdf".to_string()),
            max_size_mb:  action.max_size_mb.clone().unwrap_or_else(|| "10".to_string()),
            data_resources: action.data_resources.clone(),
            sql_resources:  action.sql_resources.clone(),
            params,
            view:         action.view.clone().unwrap_or_default(),
            return_type:  action.return_type.clone().unwrap_or_else(|| "json".to_string()),
            redirect_to:  action.redirect_to.clone(),
            body_bytes,
            content_type,
            form_action: action.form_action.clone(),   // ← nouveau
             form_columns:            action.form_columns,
            form_fullwidth_fields:   action.form_fullwidth_fields.clone(),
        };

        // ── Vérification authentification ────────────────────────────────────
        if action.auth || !action.roles.is_empty() {
            let session_id = ctx.params.get("session_id").cloned().unwrap_or_default();
            let authenticated = if session_id.is_empty() {
                false
            } else {
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                let sess = req.state().sessions.lock().unwrap();
                match sess.get(&session_id) {
                    Some(user) if user.expires_at > now => true,
                    _ => false,
                }
            };

            if !authenticated {
                // API → 401 JSON
                // Page HTML → redirect vers /login
                if ctx.return_type == "json" {
                    return Ok(Response::builder(401)
                        .body(serde_json::json!({"error": "Non authentifié"}).to_string())
                        .content_type("application/json")
                        .build());
                } else {
                    let login_url = format!("/login?next={}", urlencoding_encode(&sanitize_redirect(&path)));
                    return Ok(Response::builder(303)
                        .header("Location", login_url.as_str())
                        .build());
                }
            }
        }

        // ── Utilisateur connecté (injecté dans toutes les vues HTML) ─────────
        // Null si pas de session valide : {{#if user}} est alors faux dans les templates.
        let current_user = {
            let sid = ctx.params.get("session_id").map(String::as_str).unwrap_or("");
            session_user_json(&req.state().sessions, sid)
        };

        // ── Contrôle des rôles (clé "roles" de l'action) ─────────────────────
        // L'authentification est déjà vérifiée ci-dessus : current_user est donc non nul.
        if !action.roles.is_empty() {
            let function = current_user.get("function")
                .and_then(|f| f.as_str())
                .unwrap_or("");
            let allowed = action.roles.iter().any(|r| r.eq_ignore_ascii_case(function));
            if !allowed {
                eprintln!("[auth] 403 {} {} : rôle '{}' non autorisé (requis : {:?})",
                    sanitize_log(&method), sanitize_log(&path), sanitize_log(function), action.roles);
                return self.render_error_page(403, "Accès refusé", "Vos droits ne permettent pas d'accéder à cette page.", &ctx, &current_user);
            }
        }

        // ── Exécution du plugin ───────────────────────────────────────────────
        // Deux backends possibles (voir la section "plugins" du JSON) :
        //   Native  — la .so est chargée dans l'hôte (spawn_blocking) ;
        //   Process — le binaire tourne à côté, IPC socket Unix (vrai await).
        if let Some(plugin_path) = &action.plugin {
            if !plugin_path.is_empty() {
                let plugin_name = plugin_name_from_path(plugin_path);
                let mode = action.mode.as_deref().unwrap_or("native");
                match self.backends.get(&format!("{}:{}", plugin_name, mode)) {
                    None => return self.render_error(500,
                        &format!("Plugin '{}' (mode '{}') non chargé", plugin_name, mode)),

                    // ── Backend natif (.so chargée dans l'hôte) ──────────────
                    Some(Backend::Native(plugin)) => {
                        // Plugin synchrone (FFI) : exécuté dans le pool de threads
                        // bloquants pour ne jamais bloquer un thread de Tide.
                        let plugin  = Arc::clone(plugin);
                        let state   = req.state().clone();
                        let handle  = state.handle.clone();
                        let ctx_job = ctx.clone();
                        let outcome = handle
                            .spawn_blocking(move || plugin.execute(&ctx_job, &state))
                            .await;
                        let result = match outcome {
                            Ok(r)  => r,
                            Err(e) => {
                                eprintln!("[dispatcher] Plugin '{}' interrompu : {}", plugin_name, e);
                                return self.render_error(500, "Erreur interne du plugin");
                            }
                        };
                        return self.finish(result, &ctx, &action, &current_user, &req.state().sessions).await;
                    }

                    // ── Backend processus (IPC socket Unix) ──────────────────
                    Some(Backend::Process(m)) => {
                        // Vrai await : aucun thread bloqué ; concurrence bornée
                        // par le sémaphore du client (max_conns) + timeout.
                        //
                        // Exception : l'opération "me" lit le cache de sessions
                        // de l'hôte, inaccessible depuis un autre processus. Le
                        // dispatcher la répond lui-même (parité avec le natif).
                        let result = if ctx.operation == "me" {
                            let sid = ctx.params.get("session_id")
                                .map(String::as_str).unwrap_or("");
                            me_from_sessions(&req.state().sessions, sid)
                        } else {
                            // Tide tourne sur l'exécuteur async-std : le client de
                            // plugin utilise la socket et les délais de TOKIO, qui
                            // exigent un runtime tokio ("there is no reactor
                            // running"). L'appel est donc lancé sur le runtime de
                            // l'hôte (Handle::spawn) et son JoinHandle est attendu
                            // d'ici — même principe que spawn_blocking.
                            let m       = Arc::clone(m);
                            let ctx_job = ctx.clone();
                            let handle  = req.state().handle.clone();
                            let outcome = handle
                                .spawn(async move { m.call(&ctx_job).await })
                                .await;
                            match outcome {
                                Ok(Ok(r)) => r,
                                Ok(Err(e)) => {
                                    eprintln!("[dispatcher] Plugin '{}' : {}", plugin_name, e);
                                    return self.render_error_page(
                                        e.http_status(),
                                        "Service indisponible",
                                        "Le service demandé ne répond pas. Réessayez dans un instant.",
                                        &ctx, &current_user);
                                }
                                Err(e) => {
                                    eprintln!("[dispatcher] Appel au plugin '{}' interrompu : {}", plugin_name, e);
                                    return self.render_error(500, "Erreur interne du plugin");
                                }
                            }
                        };
                        return self.finish(result, &ctx, &action, &current_user, &req.state().sessions).await;
                    }
                }
            }
        }

        // Route sans plugin
        self.render_data(serde_json::Value::Null, &ctx, &action.fields_meta, &action.fields, &current_user)
    }

    /// Rendu commun aux deux backends (natif et processus) : transforme le
    /// `PluginResult` en réponse HTTP (données, erreur, login, logout).
    ///
    /// Les sessions sont gérées ici : sur `AuthSuccess` le dispatcher insère
    /// l'utilisateur dans le cache (indispensable en mode processus où le
    /// plugin n'y a pas accès ; redondant mais idempotent en natif), sur
    /// `AuthLogout` il le retire.
    async fn finish(
        &self,
        result: PluginResult,
        ctx: &ActionContext,
        action: &ActionConfig,
        current_user: &serde_json::Value,
        sessions: &Arc<Mutex<HashMap<String, SessionUser>>>,
    ) -> tide::Result {
        match result {
            // ── Cas standard ─────────────────────────────────────────────────
            PluginResult::Data(data) => {
                self.render_data(data, ctx, &action.fields_meta, &action.fields, current_user)
            }
            PluginResult::Error(e) => {
                eprintln!("[dispatcher] Plugin error: {}", e);
                self.render_error_page(500, "Erreur", &e, ctx, current_user)
            }

            // ── Login réussi ──────────────────────────────────────────────────
            // IMPORTANT : Tide écrase les headers en double.
            // On utilise insert_header() puis append_header() pour poser
            // plusieurs cookies sur la même réponse.
            PluginResult::AuthSuccess { session_id, jwt, redirect_to, user } => {
                let session_ttl = std::env::var("SESSION_TTL_SECONDS")
                    .unwrap_or_else(|_| "3600".to_string())
                    .parse::<i64>()
                    .unwrap_or(3600);

                // Insertion de la session côté hôte (mode processus : le plugin
                // n'a pas accès au cache ; mode natif : insertion idempotente).
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                let session_user = SessionUser {
                    id_users:   user.get("id").and_then(|v| v.as_i64()).unwrap_or(0),
                    login:      user.get("login").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    name:       user.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    first_name: user.get("first_name").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    function:   user.get("function").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    office:     user.get("office").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                    expires_at: now + session_ttl.max(0) as u64,
                };
                {
                    let mut sess = sessions.lock().unwrap();
                    sess.retain(|_, v| v.expires_at > now);
                    sess.insert(session_id.clone(), session_user);
                }

                // next vide → LOGIN_REDIRECT ; sinon on n'accepte qu'un chemin local
                let target = if redirect_to.trim().is_empty() {
                    std::env::var("LOGIN_REDIRECT").unwrap_or_else(|_| "/index".to_string())
                } else {
                    sanitize_redirect(&redirect_to)
                };

                let mut res = tide::Response::new(303);
                res.insert_header("Location", target.as_str());

                // Cookie session_id — HttpOnly (non accessible JS)
                res.insert_header(
                    "Set-Cookie",
                    format!(
                        "session_id={}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax",
                        sanitize_header(&session_id), session_ttl
                    ).as_str(),
                );
                // Cookie jwt — accessible JS pour les appels API
                res.append_header(
                    "Set-Cookie",
                    format!(
                        "jwt_token={}; Path=/; Max-Age={}; SameSite=Lax",
                        sanitize_header(&jwt), session_ttl
                    ).as_str(),
                );
                Ok(res)
            }

            // ── Login échoué ──────────────────────────────────────────────────
            PluginResult::AuthError(msg) => {
                eprintln!("[auth] Échec login : {}", msg);
                Ok(Response::builder(303)
                    .header("Location", "/login?error=1")
                    .build())
            }

            // ── Logout ────────────────────────────────────────────────────────
            PluginResult::AuthLogout { redirect_to } => {
                // Retrait de la session côté hôte (idempotent en natif).
                if let Some(sid) = ctx.params.get("session_id") {
                    sessions.lock().unwrap().remove(sid);
                }
                let mut res = tide::Response::new(303);
                res.insert_header("Location", redirect_to.as_str());
                res.insert_header("Set-Cookie",
                    "session_id=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax");
                res.append_header("Set-Cookie",
                    "jwt_token=; Path=/; Max-Age=0; SameSite=Lax");
                Ok(res)
            }
        }
    }

        // ── Rendu selon return_type ───────────────────────────────────────────
        fn render_data(&self, data: serde_json::Value, ctx: &ActionContext,
                       metas: &HashMap<String, FieldMeta>,
                       fields: &[FieldDef],
                       user: &serde_json::Value) -> tide::Result {
            match ctx.return_type.as_str() {
                "json" => {
                    let body = serde_json::to_string(&data)?;
                    Ok(Response::builder(200)
                        .body(body)
                        .content_type("application/json")
                        .build())
                }
                "html" => {
                    let view_name = ctx.view.trim_end_matches(".hbs");
                    // ── Wrapping conditionnel ─────────────────────────────────────
                    // Seuls les Arrays SQL sont wrappés dans { data, row_link, row_link_col }
                    // pour tableGeneric.
                    // Les Objects custom (health_dashboard, etc.) passent INTACTS
                    // → {{status}}, {{sessions.active}} etc. fonctionnent directement.
                    // fields (config) → fusionnés dans fields_meta
                    let mut all_metas = metas.clone();
                    for f in fields { all_metas.insert(f.name.clone(), f.meta.clone()); }

                    let data = match data {
                        // Formulaire sans plugin : construit depuis "fields" (ordre conservé)
                        serde_json::Value::Null if ctx.form_action.is_some() && !fields.is_empty() => {
                            let list: Vec<serde_json::Value> = fields.iter().map(|f| serde_json::json!({
                                "key": f.name, "value": f.value, "fullwidth": f.meta.fullwidth,
                            })).collect();
                            let mut w = serde_json::Map::new();
                            w.insert("data".into(), serde_json::json!([{ "fields": list }]));
                            w.insert("form_action".into(),
                                serde_json::Value::String(ctx.form_action.clone().unwrap_or_default()));
                            w.insert("form_columns".into(),
                                serde_json::Value::Number(ctx.form_columns.into()));
                            serde_json::Value::Object(w)
                        }
                        // Déjà enrichi par plugin_sql (data_resources non vide) → intact
                        serde_json::Value::Object(ref m) if m.contains_key("data") => data,

                        // Array + form_action → formulaire sans ressources : on construit fields
                        serde_json::Value::Array(ref arr) if ctx.form_action.is_some() => {
                            let fullwidth_set: std::collections::HashSet<&String> =
                                ctx.form_fullwidth_fields.iter().collect();
                            let data_with_meta: Vec<serde_json::Value> = arr.iter()
                                .map(|row| {
                                    if let serde_json::Value::Object(obj) = row {
                                        let fields: Vec<serde_json::Value> = obj.iter()
                                            .map(|(k, v)| serde_json::json!({
                                                "key":       k,
                                                "value":     v,
                                                "fullwidth": fullwidth_set.contains(k),
                                            }))
                                            .collect();
                                        serde_json::json!({ "fields": fields })
                                    } else { row.clone() }
                                })
                                .collect();
                            let mut w = serde_json::Map::new();
                            w.insert("data".into(), serde_json::Value::Array(data_with_meta));
                            w.insert("form_action".into(),
                                serde_json::Value::String(ctx.form_action.clone().unwrap_or_default()));
                            w.insert("form_columns".into(),
                                serde_json::Value::Number(ctx.form_columns.into()));
                            serde_json::Value::Object(w)
                        }

                        // Array sans form_action → tableau avec row_link
                        serde_json::Value::Array(_) => {
                            let mut w = serde_json::Map::new();
                            w.insert("row_link".into(),
                                serde_json::Value::String(ctx.row_link.clone().unwrap_or_default()));
                            w.insert("row_link_col".into(),
                                serde_json::Value::Number(ctx.row_link_col.into()));
                            w.insert("data".into(), data);
                            serde_json::Value::Object(w)
                        }

                        // Object custom (health, auth...) → intact
                        other => other,
                    };
                    // fields_meta : label / type / options par champ (formulaires)
                    let mut data = data;
                    apply_fields_meta(&mut data, &all_metas);

                    // Utilisateur connecté : {{user.name}}, {{user.function}}... dans toutes les vues
                    // (n'écrase pas une clé "user" déjà fournie par le plugin)
                    if let serde_json::Value::Object(m) = &mut data {
                        m.entry("user").or_insert_with(|| user.clone());
                    }

                    // Debug : JSON final envoyé au template (SF_DEBUG_DATA=1 dans .env)
                    if debug_data_enabled() {
                        println!("[dispatcher] data envoyée au template '{}' :\n{}",
                            sanitize_log(view_name),
                            serde_json::to_string_pretty(&data).unwrap_or_default());
                    }

                    match self.hbs.render(view_name, &data) {
                        Ok(html) => Ok(Response::builder(200)
                            .body(html)
                            .content_type("text/html;charset=utf-8")
                            .build()),
                        Err(e) => self.render_error(500,
                            &format!("Erreur template '{}' : {}", view_name, e)),
                    }
                    
                }
                "redirect" => {
                    let raw    = ctx.redirect_to.as_deref().unwrap_or("/");
                    let target = sanitize_redirect(raw);
                    Ok(Response::builder(303)
                        .header("Location", target.as_str())
                        .build())
                }
                other => self.render_error(500,
                    &format!("return_type inconnu : '{}'", other)),
            }
        }


    fn resolve_action(
        &self, method: &str, path: &str,
    ) -> Option<(ActionConfig, HashMap<String, String>)> {
        let key = format!("{}{}", method, path);
        if let Some(action) = self.config.get(&key) {
            return Some((action.clone(), HashMap::new()));
        }
        for (config_key, action) in &self.config {
            if !config_key.starts_with(method) { continue; }
            let config_path = &config_key[method.len()..];
            if let Some(params) = match_path_params(config_path, path) {
                return Some((action.clone(), params));
            }
        }
        None
    }

    /// Erreur affichée avec generics/error.hbs pour les routes HTML (menu, utilisateur, style),
    /// JSON `{"error": ...}` pour les autres routes ou si le template est absent/invalide.
    /// `msg` est transmis brut : Handlebars échappe lui-même `{{error}}`.
    fn render_error_page(&self, status: u16, title: &str, msg: &str,
                         ctx: &ActionContext, user: &serde_json::Value) -> tide::Result {
        if ctx.return_type != "html" {
            return self.render_error(status, msg);
        }
        let data = serde_json::json!({
            "status": status,
            "title":  title,
            "error":  msg,
            "user":   user,
        });
        match self.hbs.render("generics/error", &data) {
            Ok(html) => Ok(Response::builder(status)
                .body(html)
                .content_type("text/html;charset=utf-8")
                .build()),
            Err(e) => {
                eprintln!("[dispatcher] Template generics/error indisponible : {}", e);
                self.render_error(status, msg)
            }
        }
    }

    fn render_error(&self, status: u16, msg: &str) -> tide::Result {
        // sanitize_html protège contre le XSS si le message contient
        // des données utilisateur (ex: nom de plugin, erreur SQL)
        let safe_msg = sanitize_html(msg);
        Ok(Response::builder(status)
            .body(serde_json::json!({ "error": safe_msg }).to_string())
            .content_type("application/json")
            .build())
    }
}

/// Nom du plugin déduit du chemin référencé dans config_actions.json
/// ("./target/release/libplugin_sql.so" → "sql").
/// Fonction libre : utilisée par le dispatcher ET par main.rs.
pub fn plugin_name_from_path(path: &str) -> String {
    let filename = path.split('/').last().unwrap_or(path);
    let no_ext   = filename.split('.').next().unwrap_or(filename);
    let no_lib   = no_ext.strip_prefix("lib").unwrap_or(no_ext);
    no_lib.strip_prefix("plugin_")
          .or_else(|| no_lib.strip_prefix("plugin-"))
          .unwrap_or(no_lib)
          .to_string()
}

/// Répond à l'opération "me" pour un plugin auth en mode processus : le cache
/// de sessions vit dans l'hôte, le plugin ne peut pas le lire. Parité stricte
/// avec `do_me` de la version native (plugins/plugin_auth/src/lib.rs).
fn me_from_sessions(
    sessions:   &Mutex<HashMap<String, SessionUser>>,
    session_id: &str,
) -> PluginResult {
    if session_id.is_empty() {
        return PluginResult::Error("Non authentifié".into());
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let sess = sessions.lock().unwrap();
    match sess.get(session_id) {
        None => PluginResult::Error("Session invalide ou expirée".into()),
        Some(user) if user.expires_at <= now => {
            PluginResult::Error("Session expirée".into())
        }
        Some(user) => PluginResult::Data(serde_json::json!({
            "id_users":   user.id_users,
            "login":      user.login,
            "name":       user.name,
            "first_name": user.first_name,
            "function":   user.function,
            "office":     user.office,
            "expires_at": user.expires_at,
        })),
    }
}

/// Utilisateur de la session en JSON pour les templates (Null si absent ou expiré).
/// Seuls les champs non sensibles sont exposés : jamais session_id, JWT ni expiration.
fn session_user_json(
    sessions:   &Mutex<HashMap<String, SessionUser>>,
    session_id: &str,
) -> serde_json::Value {
    if session_id.is_empty() { return serde_json::Value::Null; }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let sess = sessions.lock().unwrap();
    match sess.get(session_id) {
        Some(u) if u.expires_at > now => serde_json::json!({
            "id":         u.id_users,
            "login":      u.login,
            "name":       u.name,
            "first_name": u.first_name,
            "function":   u.function,
            "office":     u.office,
        }),
        _ => serde_json::Value::Null,
    }
}

/// Enrichit data[0].fields avec label/type/readonly/fullwidth/options (fields_meta)
fn apply_fields_meta(data: &mut serde_json::Value, metas: &HashMap<String, FieldMeta>) {
    use serde_json::{json, Value};
    if metas.is_empty() { return; }
    let Value::Object(root) = data else { return };
    let mut static_res: Vec<(String, Value)> = Vec::new();

    if let Some(Value::Array(rows)) = root.get_mut("data") {
        if let Some(Value::Object(row0)) = rows.get_mut(0) {
            if let Some(Value::Array(fields)) = row0.get_mut("fields") {
                for f in fields.iter_mut() {
                    let Value::Object(fo) = f else { continue };
                    let key = fo.get("key").and_then(|k| k.as_str()).unwrap_or("").to_string();
                    let current = fo.get("value").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    match metas.get(&key) {
                        Some(m) => {
                            fo.insert("label".into(), json!(m.label.clone().unwrap_or_else(|| key.clone())));
                            fo.insert("type".into(),  json!(m.input_type.clone().unwrap_or_else(|| "text".into())));
                            fo.insert("readonly".into(), json!(m.readonly));
                            if m.fullwidth { fo.insert("fullwidth".into(), json!(true)); }
                            if !m.options.is_empty() {
                                let opts: Vec<Value> = m.options.iter().map(|o| json!({
                                    "val": o.val, "label": o.label,
                                    "selected": !current.is_empty() && o.val == current,
                                })).collect();
                                static_res.push((key.clone(), Value::Array(opts)));
                            }
                        }
                        None => {
                            fo.insert("label".into(), json!(key));
                            fo.insert("type".into(),  json!("text"));
                        }
                    }
                }
            }
        }
    }
    if !static_res.is_empty() {
        let res = root.entry("resources").or_insert_with(|| json!({}));
        if let Value::Object(rm) = res {
            for (k, v) in static_res { rm.entry(k).or_insert(v); }
        }
    }
}

fn match_path_params(pattern: &str, path: &str) -> Option<HashMap<String, String>> {
    let p_segs: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let r_segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if p_segs.len() != r_segs.len() { return None; }
    let mut params = HashMap::new();
    for (p, r) in p_segs.iter().zip(r_segs.iter()) {
        if let Some(name) = p.strip_prefix(':') {
            params.insert(name.to_string(), r.to_string());
        } else if p != r {
            return None;
        }
    }
    Some(params)
}

fn urlencoding_encode(s: &str) -> String {
    let mut result = String::new();
    for c in s.chars() {
        match c {
            'A'..='Z' | 'a'..='z' | '0'..='9'
            | '-' | '_' | '.' | '~' | '/' => result.push(c),
            c => {
                let bytes = c.to_string();
                for b in bytes.as_bytes() {
                    result.push_str(&format!("%{:02X}", b));
                }
            }
        }
    }
    result
}
 
fn urlencoding_decode(s: &str) -> String {
    // Remplace d'abord les + par des espaces (application/x-www-form-urlencoded)
    let with_spaces = s.replace('+', " ");
 
    // Collecte tous les octets %XX en séquences complètes avant de décoder en UTF-8.
    // L'ancienne approche (byte as char) traitait chaque octet séparément
    // → cassait les séquences multi-octets UTF-8 (ex: é = %C3%A9 → Ã©).
    let mut bytes  = Vec::new();
    let mut result = String::new();
    let mut chars  = with_spaces.chars().peekable();
 
    while let Some(c) = chars.next() {
        if c == '%' {
            let h1 = chars.next().unwrap_or('0');
            let h2 = chars.next().unwrap_or('0');
            if let Ok(byte) = u8::from_str_radix(&format!("{}{}", h1, h2), 16) {
                bytes.push(byte);
            }
        } else {
            // Flush les octets accumulés en UTF-8 avant d'ajouter le char littéral
            if !bytes.is_empty() {
                result.push_str(&String::from_utf8_lossy(&bytes));
                bytes.clear();
            }
            result.push(c);
        }
    }
 
    // Flush final des octets restants
    if !bytes.is_empty() {
        result.push_str(&String::from_utf8_lossy(&bytes));
    }
 
    result
}