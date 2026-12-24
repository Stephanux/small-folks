/* plugin_core : fichier de définition des types de données et des données nécessaires au chargement d'un plugin.
notament : sessionUser, Appstate, ActionContext, PluginResult,  */
pub mod client;
pub mod db;
pub mod ipc;
use sqlx::MySqlPool;
use tokio::runtime::Handle;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};



/// Informations utilisateur stockées dans le cache de sessions.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SessionUser {
    pub id_users:      i64,
    pub login:         String,
    pub name:          String,
    pub first_name:    String,
    pub function:      String,
    pub office:        String,
    /// Timestamp Unix d'expiration (epoch secondes)
    pub expires_at:    u64,
}

/// État partagé injecté dans chaque requête Tide.
/// Utilisé uniquement par l'hôte et les plugins NATIFS (mode cdylib) :
/// un plugin en mode « processus » n'y a jamais accès (processus séparé).
#[derive(Clone)]
pub struct AppState {
    pub pool:   MySqlPool,
    pub handle: Handle,
    pub mongo:  Option<mongodb::Client>,
    /// Cache des sessions actives : session_id → SessionUser
    /// Arc<Mutex> pour partage thread-safe entre handlers Tide
    pub sessions: Arc<Mutex<HashMap<String, SessionUser>>>,

}

/// Contexte d'action injecté par le dispatcher dans chaque plugin.
/// Contient tout ce dont le plugin a besoin pour exécuter son travail
/// sans connaître les détails de la route ou de la config.
///
/// Sérialisable : c'est le contrat hôte → plugin quand le plugin tourne en
/// MODE PROCESSUS (IPC JSON, voir `ipc.rs`). Les plugins natifs l'utilisent
/// par référence, sans sérialisation.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ActionContext {
    // ── SQL ───────────────────────────────────────────────────────────────────
    pub sql:         String,
    // ── MongoDB ───────────────────────────────────────────────────────────────
    pub collection:  String,
    pub filter:      String,
    pub operation:   String,
    // ── Upload ────────────────────────────────────────────────────────────────
    /// Dossier de destination sur le disque (lu depuis UPLOAD_DIR dans .env)
    pub upload_dir:  String,
    /// Types MIME autorisés séparés par virgule (ex: "image/jpeg,image/png,application/pdf")
    pub allowed_mime: String,
    /// Taille maximale en Mo (ex: "10")
    pub max_size_mb:  String,
    // ── Commun ────────────────────────────────────────────────────────────────
    pub params:      std::collections::HashMap<String, String>,
    pub view:        String,
    pub return_type: String,
    pub redirect_to: Option<String>,
    /// Corps brut de la requête (pour multipart/form-data)
    /// En mode processus : exclu du JSON (`#[serde(skip)]`) et envoyé en octets
    /// bruts juste après la trame JSON (voir `ipc::write_request`) — ni base64, ni copie.
    #[serde(skip)]
    pub body_bytes:  Vec<u8>,
    /// Content-Type complet de la requête (nécessaire pour parser le boundary multipart)
    pub content_type: String,
    pub data_resources: HashMap<String, String>,  // "code_countries" → "countries"
    pub sql_resources:  HashMap<String, String>,  // "countries" → "SELECT code, name_fr..."
    // Formulaire générique
    pub form_action:    Option<String>,           // ← nouveau gère l'action d'un formulaire (ex.: "/countrie")
    /// Champ fichier du formulaire multipart (utilisé par plugin_sql_upload)
    pub upload_field:   String,
    /// Requête INSERT pour la table uploads (plugin_sql_upload)
    /// Si vide → pas d'INSERT dans uploads
    pub sql_upload:     String,
    /// Nombre de colonnes : 1 (défaut) ou 2
    pub form_columns:          u8,
    /// Champs affichés sur toute la largeur en mode 2 colonnes
    pub form_fullwidth_fields: Vec<String>,
    /// Champ fichier du formulaire pour lien href sur tableau Databale
    pub row_link:              Option<String>,
    pub row_link_col:          u8,
}
/// Résultat retourné par un plugin au dispatcher.
/// Sérialisable : c'est le contrat plugin → hôte en mode processus (IPC JSON).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum PluginResult {
    /// Données JSON à sérialiser ou à passer au template Handlebars
    Data(serde_json::Value),
    /// Erreur générique → HTTP 500
    Error(String),
    /// Login réussi → dispatcher pose les cookies, insère la session et redirige.
    /// En mode processus le plugin n'a pas accès au cache de sessions : c'est le
    /// DISPATCHER qui crée la session à partir de `session_id` et `user`.
    AuthSuccess {
        session_id:  String,
        jwt:         String,
        redirect_to: String,
        user:        serde_json::Value,
    },
    /// Login échoué → dispatcher redirige vers /login?error=1
    AuthError(String),
    /// Logout → dispatcher retire la session, efface les cookies et redirige
    AuthLogout {
        redirect_to: String,
    },
}

/// Trait que chaque plugin DOIT implémenter en mode NATIF (cdylib `.so`).
///
/// # Frontière cdylib
/// Les plugins sont des `.so` / `.dll`. Chaque cdylib embarque
/// potentiellement sa propre copie de Tokio/sqlx. Pour éviter la panique
/// "this functionality requires a Tokio context", toute Future sqlx doit
/// être exécutée via `tokio::task::block_in_place` + `handle.block_on(...)`.
///
/// En mode PROCESSUS, le plugin implémente `ipc::AsyncPlugin` (async, sans
/// `AppState`) au lieu de ce trait.
pub trait Plugin: Send + Sync {
    /// Identifiant unique du plugin (ex: "countries", "regions").
    fn name(&self) -> &'static str;

    /// Exécute l'action décrite dans le contexte et retourne des données JSON.
    /// Le dispatcher se charge ensuite du rendu (html/json/redirect).
    fn execute(&self, ctx: &ActionContext, state: &AppState) -> PluginResult;
}

/// Interface FFI : le plugin appelle register_plugin pour s'enregistrer.
pub trait PluginRegistrar: Send {
    fn register_plugin(&mut self, plugin: Box<dyn Plugin>);
}

/// Convertit les paramètres nommés `:param` en `?` positionnels pour sqlx
/// et retourne les valeurs dans l'ordre d'apparition.
///
/// Partagée entre tous les plugins — évite la duplication de code.
///
/// # Exemple
/// ```
/// // "SELECT * FROM users WHERE login = :login AND mdp = :mdp"
/// // → ("SELECT * FROM users WHERE login = ? AND mdp = ?", ["steph", "secret"])
/// ```
pub fn named_to_positional(
    sql:    &str,
    params: &std::collections::HashMap<String, String>,
) -> (String, Vec<String>) {
    // Regex compilée une seule fois pour toute la durée du processus.
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r":([a-zA-Z_][a-zA-Z0-9_]*)").unwrap());
    let mut values = Vec::new();
    let sql_out = re.replace_all(sql, |caps: &regex::Captures| {
        let name = &caps[1];
        values.push(params.get(name).cloned().unwrap_or_default());
        "?"
    });
    (sql_out.to_string(), values)
}