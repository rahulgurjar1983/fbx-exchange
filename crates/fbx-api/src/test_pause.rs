//! Test stop points (`FBX_TEST_PAUSE`), shared by the binary and the service. Built for tests
//! only.

/// Waits at `point` when `FBX_TEST_PAUSE` names it.
///
/// The setting is one or more `<point>:<fifo>` separated by commas: the binary opens the FIFO to read, which waits for a writer, and goes on once the
/// writer closes it. The wait is on a thread of its own, not the runtime's, so a bound that runs
/// out while the binary is held there can still end the process. Built for tests only.
///
/// # Errors
///
/// Fails when `FBX_TEST_PAUSE` is malformed or its FIFO cannot be read.
pub async fn pause_for_test(point: &'static str) -> Result<(), String> {
    let (done, paused) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("test-pause".to_owned())
        .spawn(move || {
            let _ = done.send(pause_here_for_test(point));
        })
        .map_err(|e| format!("FBX_TEST_PAUSE: {e}"))?;
    paused.await.map_err(|e| format!("FBX_TEST_PAUSE: {e}"))?
}

/// [`pause_for_test`] on the calling thread, for a stop point inside a blocking step.
///
/// # Errors
///
/// Fails when `FBX_TEST_PAUSE` is malformed or its FIFO cannot be read.
pub fn pause_here_for_test(point: &str) -> Result<(), String> {
    use std::io::Read;
    let value = match std::env::var("FBX_TEST_PAUSE") {
        Ok(value) if value.trim().is_empty() => {
            return Err("FBX_TEST_PAUSE is set but empty".to_owned());
        }
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => return Ok(()),
        Err(std::env::VarError::NotUnicode(_)) => {
            return Err("FBX_TEST_PAUSE is not Unicode".to_owned());
        }
    };
    for one in value.split(',') {
        let (at, fifo) = one
            .split_once(':')
            .ok_or_else(|| format!("FBX_TEST_PAUSE {value} is not <point>:<fifo>[,...]"))?;
        if at == point {
            let mut held = Vec::new();
            return std::fs::File::open(fifo)
                .and_then(|mut file| file.read_to_end(&mut held))
                .map(|_| ())
                .map_err(|e| format!("FBX_TEST_PAUSE {fifo}: {e}"));
        }
    }
    Ok(())
}
