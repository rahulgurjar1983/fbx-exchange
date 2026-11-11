#![doc = include_str!("../README.md")]

/// Drops a test's database when it goes out of scope.
#[derive(Debug)]
pub struct Dropped {
    server: String,
    name: String,
}

impl Dropped {
    /// A guard for the database `name` on the server a superuser reaches at `server`.
    #[must_use]
    pub fn new(server: &str, name: &str) -> Self {
        Self {
            server: server.to_owned(),
            name: name.to_owned(),
        }
    }

    fn drop_now(&self) -> Result<(), String> {
        let server = self.server.clone();
        let statement = format!(
            "DROP DATABASE IF EXISTS \"{}\" WITH (FORCE)",
            self.name.replace('"', "\"\"")
        );
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            runtime.block_on(async {
                let (client, connection) = tokio_postgres::connect(&server, tokio_postgres::NoTls)
                    .await
                    .map_err(|e| e.to_string())?;
                let driven = tokio::spawn(connection);
                let dropped = client
                    .batch_execute(&statement)
                    .await
                    .map_err(|e| e.to_string());
                drop(client);
                let _ = driven.await;
                dropped
            })
        })
        .join()
        .map_err(|_e| "the drop's thread panicked".to_owned())?
    }
}

impl Drop for Dropped {
    fn drop(&mut self) {
        if let Err(e) = self.drop_now() {
            if std::thread::panicking() {
                eprintln!("could not drop the test database {}: {e}", self.name);
            } else {
                panic!("could not drop the test database {}: {e}", self.name);
            }
        }
    }
}
