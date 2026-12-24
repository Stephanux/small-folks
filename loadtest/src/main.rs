use goose::prelude::*;

/// Exécuté une fois par utilisateur virtuel : le cookie de session est conservé.
async fn login(user: &mut GooseUser) -> TransactionResult {
    let params = [("login", "admin"), ("mdp", "azerty")];
    let mut goose = user.post_form("/login", &params).await?;
    if let Ok(rep) = &goose.response {
        // La redirection est suivie : un échec ramène sur /login?error=1
        if rep.url().path() == "/login" {
            return user.set_failure("login refusé", &mut goose.request, None, None);
        }
    }
    Ok(())
}

/// Vérifie qu'on n'a pas été renvoyé vers la page de connexion (qui répond 200).
async fn get_protege(user: &mut GooseUser, path: &str) -> TransactionResult {
    let mut goose = user.get(path).await?;
    if let Ok(rep) = &goose.response {
        if rep.url().path() != path {
            return user.set_failure("session perdue", &mut goose.request, None, None);
        }
    }
    Ok(())
}

async fn users(u: &mut GooseUser) -> TransactionResult { get_protege(u, "/users").await }
async fn countries(u: &mut GooseUser) -> TransactionResult { get_protege(u, "/countries").await }
async fn api_countries(u: &mut GooseUser) -> TransactionResult { get_protege(u, "/api/countries").await }
async fn health(u: &mut GooseUser) -> TransactionResult { let _ = u.get("/health").await?; Ok(()) }

#[tokio::main]
async fn main() -> Result<(), GooseError> {
    GooseAttack::initialize()?
        .register_scenario(scenario!("Utilisateur connecté")
            .register_transaction(transaction!(login).set_on_start())
            .register_transaction(transaction!(users).set_weight(3)?)
            .register_transaction(transaction!(countries).set_weight(2)?)
            .register_transaction(transaction!(api_countries).set_weight(4)?)
            .register_transaction(transaction!(health).set_weight(1)?))
        .execute()
        .await?;
    Ok(())
}
