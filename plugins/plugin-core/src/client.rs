//! Client hôte des plugins en mode « processus ».
//!
//! [`ManagedPlugin`] lance le binaire du plugin, le supervise (relance avec
//! backoff s'il meurt) et expose [`ManagedPlugin::call`] au dispatcher avec :
//!
//!   - une liste blanche d'environnement (`env_clear` — le plugin ne voit que
//!     les variables listées dans config_actions.json) ;
//!   - un sémaphore de concurrence (`max_conns`) ;
//!   - un timeout par appel (`timeout`) ;
//!   - une supervision automatique : crash → relance (backoff 100 ms → 5 s).
//!
//! À la suppression (arrêt de l'hôte), le processus est tué.

use crate::ipc::{self, PING_OPERATION};
use crate::{ActionContext, PluginResult};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::UnixStream;
use tokio::process::{Child, Command};
use tokio::sync::{watch, Semaphore};

/// Description d'un plugin processus (construite par l'hôte depuis la section
/// "plugins" de config_actions.json).
#[derive(Clone)]
pub struct PluginSpec {
    /// Nom logique du plugin (ex: "sql") — identifiant dans les logs.
    pub name:      String,
    /// Chemin du binaire à lancer.
    pub bin:       PathBuf,
    /// Chemin du socket Unix (créé par le plugin, supprimé à l'arrêt).
    pub socket:    PathBuf,
    /// Environnement transmis au plugin — liste blanche (le reste est effacé).
    pub env:       HashMap<String, String>,
    /// Nombre maximal d'appels simultanés.
    pub max_conns: usize,
    /// Timeout d'un appel.
    pub timeout:   Duration,
}

/// Erreur d'un appel vers un plugin processus.
#[derive(Debug)]
pub enum CallError {
    /// Processus injoignable (mort, relance en cours, socket absent) → 503.
    Unavailable(String),
    /// Délai dépassé → 504.
    Timeout,
}

impl CallError {
    /// Code HTTP à renvoyer au client.
    pub fn http_status(&self) -> u16 {
        match self {
            CallError::Unavailable(_) => 503,
            CallError::Timeout        => 504,
        }
    }
}

impl std::fmt::Display for CallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CallError::Unavailable(m) => write!(f, "plugin indisponible : {}", m),
            CallError::Timeout        => write!(f, "délai dépassé"),
        }
    }
}

impl std::error::Error for CallError {}

/// Plugin processus supervisé, détenu par le dispatcher.
pub struct ManagedPlugin {
    name:        String,
    socket:      PathBuf,
    sem:         Arc<Semaphore>,
    timeout:     Duration,
    /// PID du processus courant (0 = aucun) — utile pour `ps` / supervision.
    pid:         Arc<AtomicU32>,
    shutdown_tx: watch::Sender<bool>,
}

impl ManagedPlugin {
    /// Lance le binaire et la supervision en arrière-plan.
    /// Nécessite un runtime tokio actif.
    pub fn spawn(spec: PluginSpec) -> Self {
        let sem = Arc::new(Semaphore::new(spec.max_conns.max(1)));
        let pid = Arc::new(AtomicU32::new(0));
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        // ── Supervision : lance le binaire, le relance s'il meurt ────────────
        let sup_spec = spec.clone();
        let sup_pid  = Arc::clone(&pid);
        tokio::spawn(async move {
            let mut backoff = Duration::from_millis(100);
            'outer: loop {
                if *shutdown_rx.borrow() { break; }

                let mut cmd = Command::new(&sup_spec.bin);
                cmd.env_clear()
                   .envs(&sup_spec.env)
                   .env("IPC_SOCKET", &sup_spec.socket)
                   .env("RUST_BACKTRACE", "1")
                   .stdin(Stdio::null())
                   .stdout(Stdio::null())
                   .stderr(Stdio::inherit())   // les logs du plugin remontent chez l'hôte
                   .kill_on_drop(true);
                let mut child: Child = match cmd.spawn() {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!("[{}] lancement impossible : {}", sup_spec.name, e);
                        sleep_or_shutdown(&mut shutdown_rx, backoff).await;
                        backoff = (backoff * 2).min(Duration::from_secs(5));
                        continue;
                    }
                };
                let child_pid = child.id().unwrap_or(0);
                sup_pid.store(child_pid, Ordering::Relaxed);
                eprintln!("[{}] processus lancé (pid {})", sup_spec.name, child_pid);
                backoff = Duration::from_millis(100);

                // Attend la fin du processus (crash ou arrêt demandé).
                // try_wait() est synchrone : pas d'attente active, et le
                // processus reste tuable via start_kill() à tout moment.
                loop {
                    if *shutdown_rx.borrow() {
                        eprintln!("[{}] arrêt demandé — processus tué", sup_spec.name);
                        let _ = child.start_kill();
                        let _ = child.wait().await;
                        break 'outer;
                    }
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            eprintln!("[{}] processus terminé : {}", sup_spec.name, status);
                            break;
                        }
                        Ok(None) => tokio::time::sleep(Duration::from_millis(200)).await,
                        Err(e)  => { eprintln!("[{}] try_wait : {}", sup_spec.name, e); break; }
                    }
                }
                sup_pid.store(0, Ordering::Relaxed);
                let _ = std::fs::remove_file(&sup_spec.socket);

                if *shutdown_rx.borrow() { break; }
                eprintln!("[{}] relance dans {:?} (supervision)", sup_spec.name, backoff);
                sleep_or_shutdown(&mut shutdown_rx, backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(5));
            }
            let _ = std::fs::remove_file(&sup_spec.socket);
            eprintln!("[{}] supervision terminée", sup_spec.name);
        });

        Self {
            name: spec.name,
            socket: spec.socket,
            sem,
            timeout: spec.timeout,
            pid,
            shutdown_tx,
        }
    }

    /// Nom du plugin.
    pub fn name(&self) -> &str { &self.name }

    /// PID du processus courant (0 = processus mort ou en relance).
    pub fn pid(&self) -> u32 { self.pid.load(Ordering::Relaxed) }

    /// Ping le plugin jusqu'à réponse (ou timeout). Utilisé au démarrage de
    /// l'hôte pour confirmer que le processus écoute vraiment.
    pub async fn wait_ready(&self, timeout: Duration) -> Result<(), CallError> {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut ctx = ActionContext::default();
        ctx.operation = PING_OPERATION.to_string();
        loop {
            match self.call(&ctx).await {
                Ok(PluginResult::Data(v)) if v.get("pong").is_some() => return Ok(()),
                Ok(other) => {
                    return Err(CallError::Unavailable(
                        format!("réponse inattendue au ping : {:?}", other)));
                }
                Err(e) => {
                    if tokio::time::Instant::now() >= deadline { return Err(e); }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }

    /// Envoie `ctx` au plugin et attend son résultat.
    /// Sémaphore (`max_conns`) + timeout ; toute erreur = plugin injoignable.
    pub async fn call(&self, ctx: &ActionContext) -> Result<PluginResult, CallError> {
        let _permit = self.sem.acquire().await
            .map_err(|_| CallError::Unavailable("client fermé".into()))?;
        let mut stream = UnixStream::connect(&self.socket).await
            .map_err(|e| CallError::Unavailable(format!("{} : {}", self.socket.display(), e)))?;
        let exchange = async {
            ipc::write_request(&mut stream, ctx).await?;
            ipc::read_response(&mut stream).await
        };
        match tokio::time::timeout(self.timeout, exchange).await {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(e))     => Err(CallError::Unavailable(format!("échange IPC : {}", e))),
            Err(_)         => Err(CallError::Timeout),
        }
    }
}

impl Drop for ManagedPlugin {
    fn drop(&mut self) {
        // Signal au superviseur : tue le processus et nettoie le socket.
        let _ = self.shutdown_tx.send(true);
    }
}

/// Dort `d` ou se réveille immédiatement si l'arrêt est demandé.
async fn sleep_or_shutdown(rx: &mut watch::Receiver<bool>, d: Duration) {
    tokio::select! {
        _ = tokio::time::sleep(d) => {}
        _ = rx.changed() => {}
    }
}