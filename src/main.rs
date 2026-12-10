// Views nest deeply as types, deeper than the default limit allows.
#![recursion_limit = "1024"]

mod app;
mod auth;
mod db;
mod format;
mod import;
mod markdown;
mod mcp;
mod model;
mod oidc;
mod sql;
mod store;
mod ui;

use std::path::PathBuf;

use topcoat::session::SessionTokenStore;

/// Opens the Postgres database, waiting up to half a minute for it. At start the database
/// or the network to it may come up a moment after this program does.
fn connect_postgres(url: &str) -> store::Store {
    let mut tries = 0;
    loop {
        match store::Store::open_postgres(url) {
            Ok(store) => return store,
            Err(error) if tries < 15 => {
                tries += 1;
                eprintln!("Postgres is not reachable yet ({error}). Trying again in 2 seconds.");
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
            Err(error) => {
                eprintln!("Could not connect to Postgres: {error}");
                std::process::exit(1);
            }
        }
    }
}

#[tokio::main]
async fn main() {
    // DATABASE_URL names a Postgres server. Without it, one SQLite file holds
    // everything, and DATA_DIR chooses where it lives.
    let store = match std::env::var("DATABASE_URL") {
        Ok(url) if !url.trim().is_empty() => connect_postgres(url.trim()),
        _ => {
            let data_dir = PathBuf::from(std::env::var("DATA_DIR").unwrap_or_else(|_| "data".to_owned()));
            std::fs::create_dir_all(&data_dir).expect("create the data directory");
            store::Store::open(&data_dir.join("bitop-kanban.sqlite")).expect("open the database")
        }
    };

    // `bitop-kanban reset-password EMAIL` makes a link for someone who is locked out,
    // for whoever runs the server to pass on.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [command, email] = args.as_slice()
        && command == "reset-password"
    {
        match store.credentials(email) {
            Ok(Some((user, _))) => {
                let code = store.create_password_reset(user.id).expect("create the reset link");
                println!("Open this on the server's address within a day to set a new password for {}:", user.name);
                println!("/reset?code={code}");
            }
            _ => {
                eprintln!("There is no account with the email {email}.");
                std::process::exit(1);
            }
        }
        return;
    }
    // `bitop-kanban import-sqlite FILE`, with DATABASE_URL set, moves an installation
    // from its SQLite file to Postgres.
    if let [command, file] = args.as_slice()
        && command == "import-sqlite"
    {
        match store.copy_from_sqlite(&PathBuf::from(file)) {
            Ok(copied) => {
                for (table, rows) in copied {
                    println!("{table}: {rows}");
                }
                println!("Copied. Start the server with the same DATABASE_URL.");
            }
            Err(error) => {
                eprintln!("Nothing was copied: {error}");
                std::process::exit(1);
            }
        }
        return;
    }
    if !args.is_empty() {
        eprintln!("Usage: bitop-kanban [reset-password EMAIL | import-sqlite FILE]");
        std::process::exit(2);
    }

    let router = app::router()
        .with(store)
        .with(auth::LoginThrottle::default())
        .with(oidc::SignIn::from_env())
        .with(SessionTokenStore::new(auth::SessionCookie))
        .build();
    topcoat::start(router).await.unwrap();
}
