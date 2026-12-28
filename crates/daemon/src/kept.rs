//! Databases that updating and going back put aside: their list for the
//! settings, and the old ones that nobody misses go by themselves.

use mellifer_protocol::KeptDb;

use crate::{Daemon, Error, Result, acts};

pub(crate) async fn list(d: &Daemon) -> Result<Vec<KeptDb>> {
    let home = d.inner.cfg.home.clone();
    let all = acts::blocking(move || Ok(mellifer_store::kept(&home))).await;
    let all = all.map_err(Error::Invalid)?.into_iter();
    Ok(all
        .map(|k| KeptDb {
            name: k.name,
            size: k.size,
            at: k.at,
        })
        .collect())
}

/// The user asked for it.
pub(crate) async fn remove(d: &Daemon, name: String) -> Result<Vec<KeptDb>> {
    let home = d.inner.cfg.home.clone();
    let gone = move || mellifer_store::drop_kept(&home, &name).map_err(|e| e.to_string());
    acts::blocking(gone)
        .await
        .map_err(|e| Error::Invalid(format!("Couldn’t delete it: {e}")))?;
    list(d).await
}

pub(crate) async fn tidy(d: Daemon) {
    // The start has other things to do.
    tokio::time::sleep(std::time::Duration::from_secs(60)).await;
    let home = d.inner.cfg.home.clone();
    let gone = acts::blocking(move || Ok(mellifer_store::tidy_kept(&home, mellifer_store::now())));
    for n in gone.await.unwrap_or_default() {
        eprintln!("melliferd: deleted {n}: over a month old, and all in it is here too");
    }
}
