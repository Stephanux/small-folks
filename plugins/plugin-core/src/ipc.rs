//! IPC hôte ↔ plugin en mode « processus ».
//!
//! Le dispatcher (hôte) et le plugin (processus séparé) communiquent sur un
//! socket Unix avec des trames préfixées :
//!
//!   requête : [u16 BE : version][u32 BE : taille JSON][JSON ActionContext]
//!             [u64 BE : taille corps][corps brut]
//!   réponse : [u16 BE : version][u32 BE : taille JSON][JSON PluginResult]
//!
//! `ActionContext.body_bytes` (corps multipart) est exclu du JSON
//! (`#[serde(skip)]`) et transporté en octets bruts juste après la trame :
//! ni base64, ni copie intermédiaire.
//!
//! Une opération réservée `__ping` est servie par [`serve`] sans atteindre le
//! plugin : elle vérifie que toute la chaîne JSON fonctionne (utilisée par
//! `client::ManagedPlugin::wait_ready`).

use crate::{ActionContext, PluginResult};
use async_trait::async_trait;
use std::io;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

/// Version du protocole IPC — incrémenter si le format des trames change.
pub const PROTO_VERSION: u16 = 1;

/// Opération réservée : « ping » servie par [`serve`] sans atteindre le plugin.
pub const PING_OPERATION: &str = "__ping";

/// Protection : taille maximale d'une trame JSON (64 Mo).
const MAX_FRAME: usize = 64 * 1024 * 1024;

/// Plugin asynchrone pour le mode « processus ».
///
/// Contrairement à [`crate::Plugin`] (mode natif cdylib), ce trait est `async`
/// et ne reçoit PAS d'`AppState` : un plugin processus n'a pas accès à la
/// mémoire de l'hôte (pool, sessions…). Il gère ses propres connexions.
#[async_trait]
pub trait AsyncPlugin: Send + Sync {
    /// Identifiant du plugin (ex: "sql", "auth").
    fn name(&self) -> &'static str;

    /// Exécute l'action décrite dans le contexte et retourne un résultat.
    async fn execute(&self, ctx: ActionContext) -> PluginResult;
}

// ── Trames ─────────────────────────────────────────────────────────────────

/// Écrit une requête : [proto][taille JSON][JSON][taille corps][corps brut].
pub async fn write_request(w: &mut (impl AsyncWriteExt + Unpin), ctx: &ActionContext) -> io::Result<()> {
    let json = serde_json::to_vec(ctx)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    if json.len() > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "contexte trop volumineux"));
    }
    w.write_all(&PROTO_VERSION.to_be_bytes()).await?;
    w.write_all(&(json.len() as u32).to_be_bytes()).await?;
    w.write_all(&json).await?;
    w.write_all(&(ctx.body_bytes.len() as u64).to_be_bytes()).await?;
    if !ctx.body_bytes.is_empty() {
        w.write_all(&ctx.body_bytes).await?;
    }
    Ok(())
}

/// Lit une requête. `Ok(None)` si le client s'est déconnecté sans trame.
pub async fn read_request(r: &mut (impl AsyncReadExt + Unpin)) -> io::Result<Option<ActionContext>> {
    let mut ver = [0u8; 2];
    match r.read_exact(&mut ver).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let proto = u16::from_be_bytes(ver);
    if proto != PROTO_VERSION {
        return Err(io::Error::new(io::ErrorKind::InvalidData,
            format!("version de protocole incompatible : {} (attendu {})", proto, PROTO_VERSION)));
    }
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await?;
    let jlen = u32::from_be_bytes(len) as usize;
    if jlen > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "trame JSON trop volumineuse"));
    }
    let mut json = vec![0u8; jlen];
    r.read_exact(&mut json).await?;
    let mut ctx: ActionContext = serde_json::from_slice(&json)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    let mut blen = [0u8; 8];
    r.read_exact(&mut blen).await?;
    let blen = u64::from_be_bytes(blen) as usize;
    if blen > 0 {
        if blen > MAX_FRAME {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "corps trop volumineux"));
        }
        let mut body = vec![0u8; blen];
        r.read_exact(&mut body).await?;
        ctx.body_bytes = body;
    }
    Ok(Some(ctx))
}

/// Écrit une réponse : [proto][taille JSON][JSON PluginResult].
pub async fn write_response(w: &mut (impl AsyncWriteExt + Unpin), result: &PluginResult) -> io::Result<()> {
    let json = serde_json::to_vec(result)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    w.write_all(&PROTO_VERSION.to_be_bytes()).await?;
    w.write_all(&(json.len() as u32).to_be_bytes()).await?;
    w.write_all(&json).await?;
    Ok(())
}

/// Lit une réponse.
pub async fn read_response(r: &mut (impl AsyncReadExt + Unpin)) -> io::Result<PluginResult> {
    let mut ver = [0u8; 2];
    r.read_exact(&mut ver).await?;
    let proto = u16::from_be_bytes(ver);
    if proto != PROTO_VERSION {
        return Err(io::Error::new(io::ErrorKind::InvalidData,
            format!("version de protocole incompatible : {} (attendu {})", proto, PROTO_VERSION)));
    }
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await?;
    let jlen = u32::from_be_bytes(len) as usize;
    if jlen > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "trame JSON trop volumineuse"));
    }
    let mut json = vec![0u8; jlen];
    r.read_exact(&mut json).await?;
    serde_json::from_slice(&json)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

// ── Côté plugin (processus) ────────────────────────────────────────────────

/// Boucle serveur d'un plugin processus : écoute sur le socket indiqué par la
/// variable d'environnement `IPC_SOCKET` (posée par l'hôte), une tâche par
/// connexion. Appelée par le `main()` du binaire du plugin.
pub async fn serve<P: AsyncPlugin + 'static>(plugin: P) -> io::Result<()> {
    let socket_path = std::env::var("IPC_SOCKET").map_err(|_| {
        io::Error::new(io::ErrorKind::NotFound,
            "IPC_SOCKET absent : ce binaire est lancé par l'hôte (mode 'process')")
    })?;

    // Socket resté d'un crash précédent ?
    let _ = std::fs::remove_file(&socket_path);
    let listener = UnixListener::bind(&socket_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Socket réservé à l'utilisateur courant : les autres processus ne
        // peuvent pas s'y brancher.
        let _ = std::fs::set_permissions(&socket_path,
            std::fs::Permissions::from_mode(0o600));
    }
    eprintln!("[{}] IPC prêt sur {}", plugin.name(), socket_path);

    let plugin = Arc::new(plugin);
    loop {
        let (mut stream, _) = match listener.accept().await {
            Ok(v) => v,
            Err(e) => { eprintln!("[{}] accept : {}", plugin.name(), e); continue; }
        };
        let plugin = Arc::clone(&plugin);
        tokio::spawn(async move {
            let ctx = match read_request(&mut stream).await {
                Ok(Some(c)) => c,
                Ok(None)    => return,   // client déconnecté sans requête
                Err(e)      => {
                    eprintln!("[{}] requête illisible : {}", plugin.name(), e);
                    return;
                }
            };
            let result = if ctx.operation == PING_OPERATION {
                PluginResult::Data(serde_json::json!({
                    "pong":  plugin.name(),
                    "proto": PROTO_VERSION,
                }))
            } else {
                plugin.execute(ctx).await
            };
            if let Err(e) = write_response(&mut stream, &result).await {
                eprintln!("[{}] réponse non envoyée : {}", plugin.name(), e);
            }
        });
    }
}