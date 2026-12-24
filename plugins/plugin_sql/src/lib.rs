use plugin_core::{ActionContext, AppState, Plugin, PluginRegistrar, PluginResult};

pub struct PluginSQL;

impl Plugin for PluginSQL {
    fn name(&self) -> &'static str { "sql" }

    fn execute(&self, ctx: &ActionContext, _state: &AppState) -> PluginResult {
        // Runtime + pool PROPRES au plugin (voir plugin-core/src/db.rs)
        let c = match plugin_core::db::sql_ctx() {
            Ok(c)  => c,
            Err(e) => return PluginResult::Error(e),
        };
        // Logique SQL partagée avec la version « processus » (src/main.rs) :
        // même contrat ActionContext → PluginResult, seul le déploiement change.
        c.rt.block_on(async {
            plugin_core::db::execute_sql(&c.pool, ctx).await
        })
    }
}

#[no_mangle]
pub fn plugin_entry(registrar: &mut dyn PluginRegistrar) {
    registrar.register_plugin(Box::new(PluginSQL));
}