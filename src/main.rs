mod dispatcher;
mod app_security;
mod helpers_hbs;   // ← nouveau pour gérer les helpers handlebars dans le dispatcher
mod mqtt_worker;   // ← nouveau pour gérer les helpers handlebars dans le dispatcher
mod ebpf_worker;  // ← décommenter quand EBPF_ENABLED=true
use dispatcher::{plugin_name_from_path, Backend, Dispatcher};
use plugin_core::client::{ManagedPlugin, PluginSpec};
use libloading::{Library, Symbol};
use mongodb::bson;
use mongodb::options::{AuthMechanism, ClientOptions, Credential};
use plugin_core::{AppState, Plugin, PluginRegistrar};
use sqlx::Row;
use sqlx::mysql::MySqlPoolOptions;
use std::collections::HashMap;
use std::env;
use std::sync::{Arc, Mutex};
use tokio::runtime::Handle;

type PluginEntryFn = unsafe fn(&mut dyn PluginRegistrar);

struct PluginRegistry {
    plugins: HashMap<String, Box<dyn Plugin>>,
}

impl PluginRegistry {
    fn new() -> Self {
        Self { plugins: HashMap::new() }
    }
}

impl PluginRegistrar for PluginRegistry {
    fn register_plugin(&mut self, plugin: Box<dyn Plugin>) {
        println!("  → Plugin enregistré : {}", plugin.name());
        self.plugins.insert(plugin.name().to_string(), plugin);
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();

    let database_url = env::var("DATABASE_URL")
        .unwrap_or_else(|_| "mysql://admin:azerty@localhost:3306/R504TP".to_string());
    let host = env::var("HOST").unwrap_or_else(|_| "127.0.0.1".to_string());
    let port = env::var("PORT").unwrap_or_else(|_| "8080".to_string());
    let config_path = env::var("CONFIG_ACTIONS")
        .unwrap_or_else(|_| "./config_actions.json".to_string());
    let templates_dir = env::var("TEMPLATES_DIR")
        .unwrap_or_else(|_| "./templates".to_string());
    let bind_addr = format!("{}:{}", host, port);

    // ── Lecture de config_actions.json ────────────────────────────────────────
    // Le JSON contient deux kinds de clés :
    //   - les routes : "GET/login", "POST/countrie", ... → ActionConfig
    //   - la section : "plugins" → { nom : { mode, bin, env, ... } }
    println!("Lecture de la configuration : {}", config_path);
    let config_str = std::fs::read_to_string(&config_path)
        .unwrap_or_else(|e| panic!("Impossible de lire {} : {}", config_path, e));
    let root: serde_json::Value = serde_json::from_str(&config_str)
        .unwrap_or_else(|e| panic!("JSON invalide dans {} : {}", config_path, e));
    let root_obj = root.as_object()
        .unwrap_or_else(|| panic!("{} doit contenir un objet JSON", config_path));
    // Section optionnelle "plugins" : mode native/process par plugin.
    let plugin_cfgs: HashMap<String, dispatcher::PluginConfig> =
        match root_obj.get("plugins") {
            Some(v) => serde_json::from_value(v.clone())
                .unwrap_or_else(|e| panic!("Section 'plugins' invalide dans {} : {}", config_path, e)),
            None => HashMap::new(),
        };
    // Les autres clés sont les routes.
    let mut routes_json = serde_json::Map::new();
    for (k, v) in root_obj {
        if k != "plugins" {
            routes_json.insert(k.clone(), v.clone());
        }
    }
    let mut config: HashMap<String, dispatcher::ActionConfig> =
        serde_json::from_value(serde_json::Value::Object(routes_json))
        .unwrap_or_else(|e| panic!("JSON invalide dans {} : {}", config_path, e));
    println!("  → {} actions chargées\n", config.len());

    // ── Mode d'exécution effectif de chaque route ────────────────────────────
    // Priorité : "mode" de la route  >  "mode" de la section "plugins"  >  "native".
    // Le résultat est écrit dans action.mode : le dispatcher n'a plus qu'à le lire.
    // `process_names` : plugins à lancer en processus (au moins une route le demande).
    let mut process_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (route, a) in config.iter_mut() {
        let path = match a.plugin.as_deref() {
            Some(p) if !p.is_empty() => p.to_string(),
            _ => continue,
        };
        let name = plugin_name_from_path(&path);
        let mut mode = a.mode.clone()
            .or_else(|| plugin_cfgs.get(&name).map(|p| p.mode.clone()))
            .unwrap_or_else(|| "native".to_string());
        if mode != "native" && mode != "process" {
            eprintln!("  ⚠ route '{}': mode '{}' inconnu (attendu native|process) — 'native' utilisé", route, mode);
            mode = "native".to_string();
        }
        if mode == "process" {
            if plugin_cfgs.get(&name).and_then(|p| p.bin.as_ref()).is_none() {
                eprintln!("  ⚠ route '{}': mode 'process' mais plugin '{}' sans 'bin' dans la section \"plugins\"", route, name);
            }
            process_names.insert(name);
        }
        a.mode = Some(mode);
    }

    // ── Pool MySQL ────────────────────────────────────────────────────────────
    println!("Connexion à la base de données...");
        let pool = MySqlPoolOptions::new()
        .max_connections(10)
        .min_connections(2)
        .acquire_timeout(std::time::Duration::from_secs(5))
        // Force utf8mb4 sur chaque nouvelle connexion du pool.
        // sqlx ne propage pas toujours ?charset=utf8mb4 de l'URL vers MariaDB
        // → SET NAMES est exécuté après chaque ouverture de connexion.
        .after_connect(|conn, _meta| Box::pin(async move {
            sqlx::query("SET NAMES utf8mb4 COLLATE utf8mb4_unicode_ci")
                .execute(conn)
                .await?;
            Ok(())
        }))
        .connect(&database_url)
        .await?;
        // Vérification du charset de connexion au démarrage
    let charset_row = sqlx::query("SHOW VARIABLES LIKE 'character_set_connection'")
        .fetch_one(&pool)
        .await?;
    let charset_val: String = charset_row.try_get(1).unwrap_or_else(|_| "inconnu".to_string());
    println!("Pool MySQL prêt — character_set_connection : {}\n", charset_val);

    // ── Client MQTT (optionnel) ───────────────────────────────────────────────
    // Démarré automatiquement si MQTT_BROKER_URL est défini dans .env
    println!("std::env::var(\"MQTT_BROKER_URL\") : {:?}",  std::env::var("MQTT_BROKER_URL"));
    if std::env::var("MQTT_BROKER_URL").is_ok() {
        println!("MQTT activé — démarrage du worker en fond...");
        let mqtt_pool = pool.clone();
        tokio::spawn(async move {
            mqtt_worker::start(mqtt_pool).await;
        });
    } else {
        println!("MQTT_BROKER_URL absent — worker MQTT désactivé\n");
    }


    // ── Client MongoDB (facultatif) ───────────────────────────────────────────
    // Variables .env :
    //   MONGODB_URI  = mongodb://localhost:27017   (obligatoire pour activer MongoDB)
    //   MONGODB_DB   = mydb                        (base de données cible)
    //   MONGODB_USER = monUser                     (optionnel)
    //   MONGODB_PASS = monMotDePasse               (optionnel)
    //   MONGODB_AUTH_DB = admin                    (base d'auth, défaut : "admin")
    let mongo: Option<mongodb::Client> = match env::var("MONGODB_URI") {
        Err(_) => {
            println!("MONGODB_URI absent — MongoDB désactivé\n");
            None
        }
        Ok(uri) => {
            println!("Connexion MongoDB...");

            // Parse l'URI en ClientOptions pour pouvoir y injecter les credentials
            match ClientOptions::parse(&uri).await {
                Err(e) => {
                    eprintln!("URI MongoDB invalide : {} (MongoDB désactivé)\n", e);
                    None
                }
                Ok(mut opts) => {
                    // Injection des credentials si MONGODB_USER est défini
                    if let Ok(user) = env::var("MONGODB_USER") {
                        let pass    = env::var("MONGODB_PASS").unwrap_or_default();
                        let auth_db = env::var("MONGODB_AUTH_DB")
                            .unwrap_or_else(|_| "admin".to_string());

                        // SCRAM-SHA-256 est le mécanisme recommandé depuis MongoDB 4.0
                        let credential = Credential::builder()
                            .username(user.clone())
                            .password(pass)
                            .source(auth_db.clone())        // base d'authentification
                            .mechanism(AuthMechanism::ScramSha256)
                            .build();

                        opts.credential = Some(credential);
                        println!("  -> Authentification : user='{}' auth_db='{}'",
                            user, auth_db);
                    } else {
                        println!("  -> Connexion sans authentification");
                    }

                    match mongodb::Client::with_options(opts) {
                        Err(e) => {
                            eprintln!("Création client MongoDB échouée : {} (MongoDB désactivé)\n", e);
                            None
                        }
                        Ok(client) => {
                            // Ping sur la base cible pour valider la connexion ET les droits
                            let db_name = env::var("MONGODB_DB")
                                .unwrap_or_else(|_| "test".to_string());
                            match client
                                .database(&db_name)
                                .run_command(bson::doc! { "ping": 1 })
                                .await
                            {
                                Ok(_) => {
                                    println!("Client MongoDB prêt (db='{}')", db_name);
                                    println!("Une nouvelle connexion sera faite dans le plugin Mongo pour une meilleure performance\n");
                                    Some(client)
                                }
                                Err(e) => {
                                    eprintln!("MongoDB ping échoué : {} (MongoDB désactivé)\n", e);
                                    None
                                }
                            }
                        }
                    }
                }
            }
        }
    };

    let handle = Handle::current();
    // Cache de sessions partagé entre tous les handlers
    let sessions = Arc::new(Mutex::new(HashMap::new()));
    let state  = AppState { pool: pool.clone(), handle, mongo, sessions};

    // ── Firewall eBPF/XDP (optionnel) ────────────────────────────────────────
    // Prérequis avant de décommenter :
    //   1. Décommenter dans Cargo.toml  : aya = { version = "0.12", features = ["async_tokio"] }
    //   2. Décommenter en tête de fichier : mod ebpf_worker;
    //   3. Compiler le kernel BPF       : cd ebpf-firewall && cargo build --release
    //   4. Dans .env                    : EBPF_ENABLED=true, EBPF_INTERFACE=eth0
    //   5. Lancer avec sudo ou CAP_BPF  : sudo ./target/release/small-folks
    //
    if std::env::var("EBPF_ENABLED").map(|v| v == "true").unwrap_or(false) {
        println!("[main] eBPF firewall activé — démarrage du worker...");
        let ebpf_pool = pool.clone();
        tokio::spawn(async move {
            ebpf_worker::start(ebpf_pool).await;
        });
    } else {
        println!("[main] EBPF_ENABLED absent ou false — firewall XDP désactivé");
    }

    // ── Plugins : deux modes de déploiement (section "plugins" du JSON) ──────
    //   "native"  (défaut) : la bibliothèque .so est chargée dans l'hôte
    //                        (libloading) — comportement historique.
    //   "process"          : le binaire est lancé en PROCESSUS SÉPARÉ et
    //                        supervisé (relance auto en cas de crash) ;
    //                        communication IPC par socket Unix (JSON).
    //                        Intérêt pédagogique : crash isolé, redémarrage
    //                        automatique, environnement sous liste blanche.
    let socket_dir = std::path::PathBuf::from(
        env::var("SF_SOCKET_DIR").unwrap_or_else(|_| "./run/plugins".to_string()));
    std::fs::create_dir_all(&socket_dir)
        .unwrap_or_else(|e| panic!("Impossible de créer {} : {}", socket_dir.display(), e));
    {
        // Dossier réservé à l'utilisateur courant (0700).
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&socket_dir,
            std::fs::Permissions::from_mode(0o700));
    }

    // 1) Plugins processus : lancés + supervisés.
    let mut backends: HashMap<String, Backend> = HashMap::new();
    let mut managed: Vec<(String, ManagedPlugin)> = Vec::new();
    for (name, pcfg) in &plugin_cfgs {
        // Lancé si déclaré "process" OU demandé en "process" par au moins une route.
        if pcfg.mode != "process" && !process_names.contains(name) { continue; }
        let bin = match &pcfg.bin {
            Some(b) => b.clone(),
            None => {
                eprintln!("  ✗ plugin '{}': mode 'process' mais champ 'bin' absent — plugin indisponible", name);
                continue;
            }
        };
        // Liste blanche : le plugin ne reçoit QUE ces variables (env_clear).
        let mut penv: HashMap<String, String> = HashMap::new();
        for key in &pcfg.env {
            match env::var(key) {
                Ok(v)  => { penv.insert(key.clone(), v); }
                Err(_) => eprintln!("  ⚠ plugin '{}': variable '{}' absente de l'environnement (.env)", name, key),
            }
        }
        let mp = ManagedPlugin::spawn(PluginSpec {
            name:      name.clone(),
            bin:       std::path::PathBuf::from(&bin),
            socket:    socket_dir.join(format!("{}.sock", name)),
            env:       penv,
            max_conns: pcfg.max_conns,
            timeout:   std::time::Duration::from_secs(pcfg.timeout_secs),
        });
        managed.push((name.clone(), mp));
    }

    // Attente brève du readiness (le superviseur continue de relancer en fond).
    if !managed.is_empty() {
        println!("Plugins en mode processus :");
        for (name, mp) in &managed {
            match mp.wait_ready(std::time::Duration::from_secs(3)).await {
                Ok(()) => println!("  ✓ {} prêt", name),
                Err(e) => eprintln!("  ⚠ {} pas encore prêt : {} (nouvelles tentatives en arrière-plan)", name, e),
            }
        }
    }

    // 2) Plugins natifs : préchargés depuis les chemins référencés dans le
    //    JSON, en écartant ceux configurés en mode "process" (seul le
    //    binaire sert dans ce cas).
    //    Une .so est chargée dès qu'au moins UNE route l'utilise en mode natif
    //    (même si le plugin est "process" par défaut dans la section "plugins").
    let plugin_paths: std::collections::HashSet<String> = config.values()
        .filter(|a| a.mode.as_deref() == Some("native"))
        .filter_map(|a| a.plugin.clone().filter(|p| !p.is_empty()))
        .collect();

    let mut _libraries: Vec<Library> = Vec::new();
    let mut registry = PluginRegistry::new();

    println!("Chargement des plugins natifs :");
    for path in &plugin_paths {
        unsafe {
            match Library::new(path) {
                Ok(lib) => {
                    match lib.get::<Symbol<PluginEntryFn>>(b"plugin_entry") {
                        Ok(func) => {
                            func(&mut registry);
                            _libraries.push(lib);
                        }
                        Err(e) => eprintln!("  ✗ {} — symbole introuvable: {}", path, e),
                    }
                }
                Err(e) => eprintln!("  ✗ {} — chargement échoué: {}", path, e),
            }
        }
    }

    // 3) Assemblage des backends : natifs d'abord, puis processus.
    for (name, p) in registry.plugins {
        backends.insert(format!("{}:native", name), Backend::Native(Arc::from(p)));
    }
    for (name, mp) in managed {
        backends.insert(format!("{}:process", name), Backend::Process(Arc::new(mp)));
    }

    // ── Dispatcher ───────────────────────────────────────────────────────────
    let dispatcher = Arc::new(Dispatcher::new(
        config,
        backends,
        &templates_dir,
    )?);

    // ── Serveur Tide ──────────────────────────────────────────────────────────
    let mut app = tide::with_state(state);
    // Journal HTTP (2 lignes par requête) : désactivable avec SF_HTTP_LOG=0 dans .env
    if env::var("SF_HTTP_LOG").map(|v| !matches!(v.trim(), "0" | "false" | "FALSE" | "no")).unwrap_or(true) {
        tide::log::start();
        app.with(tide::log::LogMiddleware::new());
    }

    //── Static directories ──────────────────────────────────────────────────────────
    app.at("/images").serve_dir("public/images/")?;
    app.at("/css").serve_dir("public/css/")?;
    app.at("/uploads").serve_dir("uploads/")?;

    // Route de santé (hors dispatcher) voir si possible utiliser un plugin_eBPF pour taille mémoire, dispo serveur.
    app.at("/health").get(|_| async move {
        Ok(tide::Response::builder(200)
            .body("{\"status\":\"ok\"}")
            .content_type("application/json")
            .build())
    });

    // ── Catch-all : toutes les routes passent par le dispatcher ───────────────
    {
        let d = Arc::clone(&dispatcher);
        app.at("/*").all(move |req| {
            let d = Arc::clone(&d);
            async move { d.handle(req).await }
        });
    }
    {
        let d = Arc::clone(&dispatcher);
        app.at("/").all(move |req| {
            let d = Arc::clone(&d);
            async move { d.handle(req).await }
        });
    }

    println!("\nServeur Tide démarré sur http://{}", bind_addr);
    println!("Configuration : {}", config_path);
    println!("Templates     : {}", templates_dir);
    println!("Route de santé: GET /health\n");

    app.listen(bind_addr).await?;
    Ok(())
}
