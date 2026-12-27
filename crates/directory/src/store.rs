//! The directory on disk: opening with the keyring or a password, saving atomically with
//! backups, and noticing when someone else changed the file.

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

use crate::crypto::{self, Cost, KEY_LEN};
use crate::format::{self, Header, Slot, SlotKind};
use crate::tree::Directory;
use crate::Error;

/// Backups kept: `connections.rtd.1` (the newest) to `.5`.
pub const BACKUPS: usize = 5;

/// The largest directory file opened (tens of thousands of connections fit in a few
/// MiB): an `.rtd` from someone else is otherwise read whole, whatever its size. Nothing
/// larger is written either: it couldn't be opened again.
pub const MAX_FILE: u64 = 64 << 20;

/// Where the wrapping key of a keyring slot is kept (the desktop keyring, or a stand-in
/// in tests).
pub trait Secrets {
    /// The key saved for this directory, if any.
    fn get(&self, id: &[u8; 16]) -> Result<Option<Zeroizing<[u8; KEY_LEN]>>, String>;
    fn put(&self, id: &[u8; 16], key: &[u8; KEY_LEN]) -> Result<(), String>;
    fn clear(&self, id: &[u8; 16]) -> Result<(), String>;
}

/// A new password's salt and the key Argon2id derives from it: the slow part of setting
/// a password (64 MiB, a few hundred milliseconds), which needs no store, so that it can
/// run off a thread that must stay responsive. See [`Store::set_derived_password`].
pub struct DerivedPassword {
    salt: [u8; 16],
    cost: Cost,
    key: Zeroizing<[u8; KEY_LEN]>,
}

impl DerivedPassword {
    pub fn new(password: &str) -> Result<DerivedPassword, Error> {
        DerivedPassword::with_cost(password, Cost::DEFAULT)
    }

    pub fn with_cost(password: &str, cost: Cost) -> Result<DerivedPassword, Error> {
        if password.is_empty() {
            return Err(Error::Invalid("the password can't be empty".into()));
        }
        let salt: [u8; 16] = crypto::random();
        let key = crypto::derive(password, &salt, cost).map_err(Error::Invalid)?;
        Ok(DerivedPassword { salt, cost, key })
    }
}

/// `$XDG_DATA_HOME/rustytsc/connections.rtd` (`~/.local/share/...` by default), always an
/// absolute path: where there is no home folder at all, one that isn't there and can't be
/// made, never one in the folder the program was started in.
pub fn default_path() -> PathBuf {
    let base = rdpfile::folders::xdg("XDG_DATA_HOME", ".local/share").unwrap_or_else(|| "/nonexistent".into());
    base.join("rustytsc").join("connections.rtd")
}

/// An open directory: its contents and what is needed to save them again.
pub struct Store {
    path: PathBuf,
    header: Header,
    key: Zeroizing<[u8; KEY_LEN]>,
    /// The file's hash when read or last saved; `None` before it is first written.
    on_disk: Option<[u8; 32]>,
    /// The file's header (its id and key slots) when read or last saved, apart from
    /// `header`, which this process may have changed since (a password set here).
    header_on_disk: Option<Header>,
    /// The data keys used before the password was changed or removed here, until a save
    /// has moved every backup off them (see [`Store::rekey`]).
    rekeyed_from: Vec<Zeroizing<[u8; KEY_LEN]>>,
    /// Whether the next save checks that every backup is under this file's header: once
    /// per opening of a file (a crash may have stopped the last rekeying), after a rekey, and
    /// again after a save that couldn't rekey them all.
    backups_unchecked: bool,
    pub dir: Directory,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store").field("path", &self.path).field("slots", &self.header.slots.len()).finish_non_exhaustive()
    }
}

impl Store {
    /// A new directory at `path` (not written until `save`), opened by the keyring, a
    /// password, or both. With neither, there is no way to open it again.
    pub fn create(path: &Path, dir: Directory, keyring: Option<&dyn Secrets>, password: Option<&str>) -> Result<Store, Error> {
        Self::create_with_cost(path, dir, keyring, password, Cost::DEFAULT)
    }

    pub fn create_with_cost(path: &Path, dir: Directory, keyring: Option<&dyn Secrets>, password: Option<&str>, cost: Cost) -> Result<Store, Error> {
        let path = &real_path(path);
        if path.exists() {
            return Err(Error::Exists(path.into()));
        }
        Self::new_at(path, dir, keyring, password, cost)
    }

    /// [`create_with_cost`](Self::create_with_cost) without its check that `path` is new.
    fn new_at(path: &Path, dir: Directory, keyring: Option<&dyn Secrets>, password: Option<&str>, cost: Cost) -> Result<Store, Error> {
        if keyring.is_none() && password.is_none() {
            return Err(Error::Invalid("a directory needs the keyring or a password to open it".into()));
        }
        // A new id: no backup there is this directory's, so none needs checking.
        let mut s = Store { path: path.into(), header: Header { id: crypto::random(), slots: Vec::new() }, key: crypto::new_key(), on_disk: None, header_on_disk: None, rekeyed_from: Vec::new(), backups_unchecked: false, dir };
        if let Some(k) = keyring {
            s.add_keyring(k)?;
        }
        if let Some(p) = password {
            s.set_password_with_cost(Some(p), cost, keyring)?;
        }
        Ok(s)
    }

    /// Open `path`: by the keyring if it has a keyring slot and the key is there, else
    /// by `password`. `NeedPassword` when a password would open it but none was given.
    pub fn open(path: &Path, keyring: Option<&dyn Secrets>, password: Option<&str>) -> Result<Store, Error> {
        let path = &real_path(path);
        let bytes = crate::read_capped(path, MAX_FILE, "a connections directory")?;
        Self::open_bytes(path, &bytes, keyring, password)
    }

    /// [`open`](Self::open) on `bytes`, already read from `path`: a caller that also
    /// decides something on them (whether they are what it exported) opens those very
    /// bytes, not a second read that may find another file. Bytes past [`MAX_FILE`] are
    /// refused as [`open`](Self::open) refuses such a file.
    pub fn open_bytes(path: &Path, bytes: &[u8], keyring: Option<&dyn Secrets>, password: Option<&str>) -> Result<Store, Error> {
        if bytes.len() as u64 > MAX_FILE {
            return Err(Error::Invalid(format!("{}: too large to be a connections directory (over {} KiB)", path.display(), MAX_FILE / 1024)));
        }
        let path = &real_path(path);
        let (header, body_at) = format::parse_header(bytes)?;
        let mut keyring_error = None;
        let mut key = None;
        if let (Some(slot), Some(k)) = (header.keyring_slot(), keyring) {
            match k.get(&header.id) {
                Ok(Some(w)) => key = slot.unwrap(&header.id, &w),
                Ok(None) => {}
                Err(e) => keyring_error = Some(e),
            }
        }
        if key.is_none() {
            match (header.password_slot(), password) {
                (Some(slot), Some(p)) => {
                    let SlotKind::Password { salt, cost } = &slot.kind else { unreachable!() };
                    let w = crypto::derive(p, salt, *cost).map_err(Error::Invalid)?;
                    key = Some(slot.unwrap(&header.id, &w).ok_or(Error::WrongPassword)?);
                }
                (Some(_), None) => return Err(Error::NeedPassword),
                (None, _) => return Err(Error::Keyring(keyring_error.unwrap_or_else(|| "the keyring doesn't have this directory's key".into()))),
            }
        }
        let key = key.ok_or(Error::Keyring("the keyring's key doesn't open this directory".into()))?;
        let plain = format::decrypt_body(bytes, body_at, &key)?;
        let dir = Directory::from_json(&plain)?;
        Ok(Store { path: path.into(), header_on_disk: Some(header.clone()), header, key, on_disk: Some(crypto::sha256(bytes)), rekeyed_from: Vec::new(), backups_unchecked: true, dir })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn id(&self) -> [u8; 16] {
        self.header.id
    }

    pub fn has_keyring(&self) -> bool {
        self.header.keyring_slot().is_some()
    }

    pub fn has_password(&self) -> bool {
        self.header.password_slot().is_some()
    }

    /// Add a keyring slot (a new random wrapping key, saved in `keyring`).
    pub fn add_keyring(&mut self, keyring: &dyn Secrets) -> Result<(), Error> {
        let w = crypto::new_key();
        keyring.put(&self.header.id, &w).map_err(Error::Keyring)?;
        self.header.slots.retain(|s| s.kind != SlotKind::Keyring);
        self.header.slots.push(Slot::wrap(&self.header.id, SlotKind::Keyring, &w, &self.key));
        Ok(())
    }

    /// Drop the keyring slot; a password must remain to open the directory.
    pub fn remove_keyring(&mut self, keyring: &dyn Secrets) -> Result<(), Error> {
        if !self.has_password() {
            return Err(Error::Invalid("set a password first: without the keyring, only a password opens the directory".into()));
        }
        self.header.slots.retain(|s| s.kind != SlotKind::Keyring);
        keyring.clear(&self.header.id).map_err(Error::Keyring)
    }

    /// Set or change the password (`Some`) or remove it (`None`, only with a keyring slot).
    /// Changing or removing one also changes the data key (see [`Store::rekey`]); with a
    /// keyring slot, `keyring` must hold its key then.
    pub fn set_password(&mut self, password: Option<&str>, keyring: Option<&dyn Secrets>) -> Result<(), Error> {
        self.set_password_with_cost(password, Cost::DEFAULT, keyring)
    }

    pub fn set_password_with_cost(&mut self, password: Option<&str>, cost: Cost, keyring: Option<&dyn Secrets>) -> Result<(), Error> {
        let derived = password.map(|p| DerivedPassword::with_cost(p, cost)).transpose()?;
        self.set_derived_password(derived, keyring)
    }

    /// As [`set_password`](Self::set_password), with the new password's key derived
    /// beforehand ([`DerivedPassword::new`], which may run on another thread).
    pub fn set_derived_password(&mut self, password: Option<DerivedPassword>, keyring: Option<&dyn Secrets>) -> Result<(), Error> {
        if password.is_none() && !self.has_keyring() {
            return Err(Error::Invalid("without a password, only the keyring opens the directory; add it first".into()));
        }
        if self.has_password() {
            self.rekey(keyring)?;
        }
        self.header.slots.retain(|s| !matches!(s.kind, SlotKind::Password { .. }));
        if let Some(p) = password {
            self.header.slots.push(Slot::wrap(&self.header.id, SlotKind::Password { salt: p.salt, cost: p.cost }, &p.key, &self.key));
        }
        Ok(())
    }

    /// A new data key, for when the password changes or goes: anyone who had the old
    /// password (or a copy of the file from then) could otherwise take the data key from
    /// an old copy and read every later version. The password slot goes (the caller sets
    /// the new one); the keyring slot keeps its key, from `keyring`, around the new data
    /// key. The next save re-encrypts the backups under the new key (they would still
    /// open with the old password).
    fn rekey(&mut self, keyring: Option<&dyn Secrets>) -> Result<(), Error> {
        let new = crypto::new_key();
        let id = self.header.id;
        let mut slots = Vec::new();
        if let Some(slot) = self.header.keyring_slot() {
            let k = keyring.ok_or_else(|| Error::Keyring("the keyring is needed to change the password".into()))?;
            let w = k.get(&id).map_err(Error::Keyring)?.ok_or_else(|| Error::Keyring("the keyring doesn't have this directory's key".into()))?;
            if slot.unwrap(&id, &w).as_deref() != Some(&*self.key) {
                return Err(Error::Keyring("the keyring's key doesn't open this directory".into()));
            }
            slots.push(Slot::wrap(&id, SlotKind::Keyring, &w, &new));
        }
        self.header.slots = slots;
        let old = std::mem::replace(&mut self.key, new);
        self.rekeyed_from.push(old);
        self.backups_unchecked = true;
        Ok(())
    }

    /// Save, unless the file changed on disk since it was read or last saved
    /// (`ChangedOnDisk`: reload, `save_anyway`, or `save_copy`; `KeysChangedOnDisk` when
    /// its password or keyring slot changed: reload or `save_copy` only).
    pub fn save(&mut self) -> Result<(), Error> {
        // The check and the write as one: another writer (the app, `rustytsc --import`)
        // can't save between them.
        let _lock = lock(&self.path)?;
        let now = match fs::read(&self.path) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(Error::Io(self.path.clone(), e)),
        };
        if now.as_deref().map(crypto::sha256) != self.on_disk {
            self.check_keys(now.as_deref())?;
            return Err(Error::ChangedOnDisk);
        }
        self.write()
    }

    /// Save over whatever is on disk (keeping it as the newest backup), unless its keys
    /// changed (`KeysChangedOnDisk`).
    pub fn save_anyway(&mut self) -> Result<(), Error> {
        let _lock = lock(&self.path)?;
        let now = match fs::read(&self.path) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(Error::Io(self.path.clone(), e)),
        };
        self.check_keys(now.as_deref())?;
        self.write()
    }

    /// `KeysChangedOnDisk` if `on_disk` (the file as it is now) has another id or other
    /// key slots than when it was read or last saved here: its password was changed (or
    /// its keyring slot added or removed) elsewhere, by `rustytsc --directory-password`,
    /// say. Writing this version over it would bring back the slots, and so the
    /// password, it had before, without a word. A file that is gone, or isn't a directory
    /// file any more, changed no password.
    fn check_keys(&self, on_disk: Option<&[u8]>) -> Result<(), Error> {
        let Some(read) = &self.header_on_disk else { return Ok(()) };
        match on_disk.map(format::parse_header) {
            Some(Ok((now, _))) if now != *read => Err(Error::KeysChangedOnDisk),
            _ => Ok(()),
        }
    }

    /// Whether the directory, as it is now, can be saved: `Invalid` when its file would be
    /// larger than one that is opened ([`MAX_FILE`]).
    pub fn check_size(&self) -> Result<(), Error> {
        self.encoded(&self.header, &self.key).map(drop)
    }

    /// The directory's file under `header` and `key`, unless it would be too large to open.
    fn encoded(&self, header: &Header, key: &[u8; KEY_LEN]) -> Result<Vec<u8>, Error> {
        let bytes = format::encode(header, key, &self.dir.to_json());
        if bytes.len() as u64 > MAX_FILE {
            let mib = |n: u64| n as f64 / (1 << 20) as f64;
            return Err(Error::Invalid(format!(
                "the file would be larger than can be opened again ({:.1} MiB, and the most is {} MiB)",
                mib(bytes.len() as u64),
                mib(MAX_FILE)
            )));
        }
        Ok(bytes)
    }

    /// The save itself, under [`lock`].
    fn write(&mut self) -> Result<(), Error> {
        let bytes = self.encoded(&self.header, &self.key)?;
        remove_leftovers(&self.path);
        // The new file is on disk before a backup is touched: a save that fails for want
        // of space changes none of them.
        let new = Staged::write(&self.path, &bytes)?;
        rotate_backups(&self.path)?;
        new.put_in_place()?;
        self.on_disk = Some(crypto::sha256(&bytes));
        self.header_on_disk = Some(self.header.clone());
        if self.backups_unchecked {
            // Kept for the next save to try again if this fails: the file itself is
            // saved, but a backup left behind would still open with the old password.
            self.rekey_backups().map_err(|e| Error::BackupsNotRekeyed(e.to_string()))?;
            self.backups_unchecked = false;
            self.rekeyed_from.clear();
        }
        Ok(())
    }

    /// Every backup of this directory under this file's header and key. One under other
    /// slots (from before a password change here, whether the save after it failed or
    /// the process ended first) is re-encrypted when a key held here opens it, else
    /// removed: the old password could still open it. Backups of another directory (an
    /// id of their own) or that aren't directory files are left as they are. One that
    /// can't be read is left too, with a warning: it can't be checked, and deleting a
    /// file the user didn't ask to delete isn't ours to do; rotation drops it in time.
    fn rekey_backups(&self) -> Result<(), Error> {
        #[cfg(test)]
        if tests::REKEY_FAILS.with(|f| f.take()) {
            return Err(Error::Io(backup(&self.path, 1), std::io::Error::other("a test's failure")));
        }
        for n in 1..=BACKUPS {
            let b = backup(&self.path, n);
            match fs::metadata(&b) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                // A folder, say: no password opens it. Not read either, which a FIFO
                // would hang.
                Ok(m) if !m.is_file() => continue,
                _ => {}
            }
            let bytes = match fs::read(&b) {
                Ok(bytes) => bytes,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                // Another user's (after a `sudo rustytsc`), say. This runs on the first
                // save of every opening, which must not fail for such a file every time.
                Err(e) => {
                    eprintln!("rustytsc: warning: the directory's backup {} can't be read, so it wasn't checked: {e}", b.display());
                    continue;
                }
            };
            let Ok((header, at)) = format::parse_header(&bytes) else { continue };
            if header.id != self.header.id || header == self.header {
                continue;
            }
            let plain = std::iter::once(&self.key).chain(&self.rekeyed_from).find_map(|k| format::decrypt_body(&bytes, at, k).ok());
            match plain {
                Some(plain) => write_atomic(&b, &format::encode(&self.header, &self.key, &plain))?,
                None => fs::remove_file(&b).map_err(|e| Error::Io(b.clone(), e))?,
            }
        }
        Ok(())
    }

    /// Save to another file (same keys), leaving this one as it is. Returns the SHA-256
    /// of what was written, for a caller that records it.
    pub fn save_copy(&self, path: &Path) -> Result<[u8; 32], Error> {
        if path.exists() {
            return Err(Error::Exists(path.into()));
        }
        let bytes = self.encoded(&self.header, &self.key)?;
        write_atomic(path, &bytes)?;
        Ok(crypto::sha256(&bytes))
    }

    /// [`save_copy`](Self::save_copy) under a new data key that only the keyring opens,
    /// with the key it holds now: for a copy saved because the password changed elsewhere
    /// (`KeysChangedOnDisk`), which the password from before, perhaps one that leaked,
    /// must not open. `Invalid` when the directory has no keyring slot.
    pub fn save_copy_keyring_only(&self, path: &Path, keyring: &dyn Secrets) -> Result<[u8; 32], Error> {
        if path.exists() {
            return Err(Error::Exists(path.into()));
        }
        if !self.has_keyring() {
            return Err(Error::Invalid("only a password opens this directory, not the keyring".into()));
        }
        let id = self.header.id;
        let w = keyring.get(&id).map_err(Error::Keyring)?.ok_or_else(|| Error::Keyring("the keyring doesn't have this directory's key".into()))?;
        let key = crypto::new_key();
        let header = Header { id, slots: vec![Slot::wrap(&id, SlotKind::Keyring, &w, &key)] };
        let bytes = self.encoded(&header, &key)?;
        write_atomic(path, &bytes)?;
        Ok(crypto::sha256(&bytes))
    }

    /// A file holding `dir`, opened by `password` only (for export), written through a
    /// new file renamed over `path`: a file already there is replaced only once the new
    /// one is complete, and stays as it was if the export fails. Returns the SHA-256 of
    /// what was written, for a caller that records it.
    pub fn export(path: &Path, dir: Directory, password: &str) -> Result<[u8; 32], Error> {
        Self::export_with_cost(path, dir, password, Cost::DEFAULT)
    }

    pub fn export_with_cost(path: &Path, dir: Directory, password: &str, cost: Cost) -> Result<[u8; 32], Error> {
        let s = Self::new_at(path, dir, None, Some(password), cost)?;
        let bytes = s.encoded(&s.header, &s.key)?;
        write_atomic(path, &bytes)?;
        Ok(crypto::sha256(&bytes))
    }
}

/// The file a symbolic link at `path` leads to (through any number of links), else
/// `path`. The directory is saved by renaming a new file over it, which would replace
/// the link itself: the file it leads to (in a synced folder, say) would no longer get
/// the changes. Saving, backups and the lock go beside the real file instead.
fn real_path(path: &Path) -> PathBuf {
    let mut at = path.to_path_buf();
    // As many links as the kernel follows (MAXSYMLINKS); a loop ends there.
    for _ in 0..40 {
        if !fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink()) {
            break;
        }
        let Ok(to) = fs::read_link(&at) else { break };
        at = match at.parent() {
            Some(dir) if to.is_relative() => dir.join(to),
            _ => to,
        };
    }
    at
}

fn backup(path: &Path, n: usize) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(format!(".{n}"));
    PathBuf::from(s)
}

/// connections.rtd.4 → .5, ..., .1 → .2, then a copy of the current file as .1. The copy is
/// made first, so that when it can't be, the backups stay as they are. Nothing is done when
/// the newest backup is the current file already: a save that failed after this point, or a
/// crash there, had made it, and each new try would push an older version out for another
/// copy of the same one. A folder at a backup's name isn't one: it stays, and is passed over.
fn rotate_backups(path: &Path) -> Result<(), Error> {
    if !path.exists() {
        return Ok(());
    }
    let slots: Vec<PathBuf> = (1..=BACKUPS).map(|n| backup(path, n)).filter(|b| !fs::symlink_metadata(b).is_ok_and(|m| m.is_dir())).collect();
    let Some(newest) = slots.first() else { return Ok(()) };
    let current = fs::read(path).map_err(|e| Error::Io(path.into(), e))?;
    // (Only a file of that size is read: a FIFO would hang.)
    if fs::metadata(newest).is_ok_and(|m| m.is_file() && m.len() == current.len() as u64) && fs::read(newest).is_ok_and(|b| b == current) {
        return Ok(());
    }
    let copy = Staged::write(newest, &current)?;
    for pair in slots.windows(2).rev() {
        if fs::symlink_metadata(&pair[0]).is_ok() {
            fs::rename(&pair[0], &pair[1]).map_err(|e| Error::Io(pair[0].clone(), e))?;
        }
    }
    copy.put_in_place()
}

/// Hold the lock of the directory at `path` (`path.lock` beside it, an flock) until the
/// returned file is dropped: one save at a time, across processes.
fn lock(path: &Path) -> Result<fs::File, Error> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| Error::Io(dir.into(), e))?;
    }
    let mut name = path.as_os_str().to_owned();
    name.push(".lock");
    let name = PathBuf::from(name);
    let f = fs::OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(&name).map_err(|e| Error::Io(name.clone(), e))?;
    // It waits, and goes with the file. (A signal ends the wait: it is taken up again.)
    loop {
        match f.lock() {
            Ok(()) => return Ok(f),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(Error::Io(name, e)),
        }
    }
}

/// Write `path` anew: a crash leaves either the old file or the new one.
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    Staged::write(path, bytes)?.put_in_place()
}

/// What `path` will hold, in a temporary file beside it (mode 0600, a name of this write's
/// own, so two writers never share one) that is on disk already. It goes when this does,
/// unless it was put in place.
struct Staged {
    tmp: PathBuf,
    path: PathBuf,
}

impl Staged {
    fn write(path: &Path, bytes: &[u8]) -> Result<Staged, Error> {
        // A random name: one made of the process's number alone may be there already, left
        // by a process that was ended while saving (in a sandbox each run may have the
        // same number).
        let random = u64::from_le_bytes(crypto::random());
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(format!(".{}-{random:016x}.tmp", std::process::id()));
        let tmp = PathBuf::from(tmp);
        let mut f = fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp).map_err(|e| Error::Io(tmp.clone(), e))?;
        // Made: from here on it is removed if anything fails.
        let staged = Staged { tmp, path: path.into() };
        f.write_all(bytes).and_then(|()| f.sync_all()).map_err(|e| Error::Io(path.into(), e))?;
        Ok(staged)
    }

    /// Rename it over the file it is for.
    fn put_in_place(self) -> Result<(), Error> {
        fs::rename(&self.tmp, &self.path).map_err(|e| Error::Io(self.path.clone(), e))?;
        if let Some(dir) = self.path.parent().and_then(|d| fs::File::open(d).ok()) {
            let _ = dir.sync_all();
        }
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        // (Not there any more once in place.)
        let _ = fs::remove_file(&self.tmp);
    }
}

/// Remove the temporary files of saves of `path` (and of its backups) that were ended
/// midway. Under [`lock`], so none is being written now.
fn remove_leftovers(path: &Path) {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else { return };
    let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let left = e.file_name().as_encoded_bytes().strip_prefix(name.as_encoded_bytes()).is_some_and(is_leftover);
        if left && e.file_type().is_ok_and(|t| t.is_file()) {
            let _ = fs::remove_file(e.path());
        }
    }
}

/// Whether what follows the directory file's name is what [`Staged`] adds, and no other
/// program's or the user's: `.PID-HEX.tmp`, with a backup's `.N` before it perhaps.
fn is_leftover(rest: &[u8]) -> bool {
    let Some(rest) = std::str::from_utf8(rest).ok().and_then(|r| r.strip_prefix('.')?.strip_suffix(".tmp")) else { return false };
    let own = match rest.split_once('.') {
        Some((n, own)) if n.parse().is_ok_and(|n: usize| (1..=BACKUPS).contains(&n)) => own,
        Some(_) => return false,
        None => rest,
    };
    let all = |s: &str, digit: fn(&u8) -> bool| !s.is_empty() && s.as_bytes().iter().all(digit);
    own.split_once('-').is_some_and(|(pid, n)| all(pid, u8::is_ascii_digit) && all(n, u8::is_ascii_hexdigit))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::crypto::TEST_COST;
    use crate::tree::{Credentials, Kind, Value};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    thread_local! {
        /// Makes this thread's next rekeying of the backups fail, as a full disk would.
        pub(super) static REKEY_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// A keyring in memory.
    #[derive(Default)]
    pub struct FakeKeyring(RefCell<HashMap<[u8; 16], [u8; 32]>>);

    impl Secrets for FakeKeyring {
        fn get(&self, id: &[u8; 16]) -> Result<Option<Zeroizing<[u8; 32]>>, String> {
            Ok(self.0.borrow().get(id).map(|k| Zeroizing::new(*k)))
        }
        fn put(&self, id: &[u8; 16], key: &[u8; 32]) -> Result<(), String> {
            self.0.borrow_mut().insert(*id, *key);
            Ok(())
        }
        fn clear(&self, id: &[u8; 16]) -> Result<(), String> {
            self.0.borrow_mut().remove(id);
            Ok(())
        }
    }

    /// A keyring service that isn't running.
    pub struct NoKeyring;

    impl Secrets for NoKeyring {
        fn get(&self, _: &[u8; 16]) -> Result<Option<Zeroizing<[u8; 32]>>, String> {
            Err("no keyring service runs".into())
        }
        fn put(&self, _: &[u8; 16], _: &[u8; 32]) -> Result<(), String> {
            Err("no keyring service runs".into())
        }
        fn clear(&self, _: &[u8; 16]) -> Result<(), String> {
            Err("no keyring service runs".into())
        }
    }

    pub fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rustytsc-directory-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn sample() -> Directory {
        let mut d = Directory::new();
        let g = d.add(d.root, Kind::Group, "Servers").unwrap();
        let c = d.add(g, Kind::Connection, "pc").unwrap();
        let n = d.get_mut(c).unwrap();
        n.settings.insert("full address".into(), Value::Str("pc.example.com".into()));
        n.server = Some(Credentials { user: "alice".into(), domain: String::new(), password: Zeroizing::new("s3cret".into()) });
        d
    }

    #[test]
    fn keyring_round_trip_and_nothing_in_the_clear() {
        let t = temp_dir("keyring");
        let path = t.join("connections.rtd");
        let k = FakeKeyring::default();
        let mut s = Store::create(&path, sample(), Some(&k), None).unwrap();
        s.save().unwrap();
        let bytes = fs::read(&path).unwrap();
        for secret in ["s3cret", "alice", "pc.example.com", "Servers"] {
            assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()), "{secret} is readable in the file");
        }
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        let back = Store::open(&path, Some(&k), None).unwrap();
        assert_eq!(back.dir, s.dir);
    }

    #[test]
    fn password_round_trip_and_wrong_password() {
        let t = temp_dir("password");
        let path = t.join("c.rtd");
        let mut s = Store::create_with_cost(&path, sample(), None, Some("correct horse"), TEST_COST).unwrap();
        s.save().unwrap();
        assert!(matches!(Store::open(&path, None, None), Err(Error::NeedPassword)));
        assert!(matches!(Store::open(&path, None, Some("wrong")), Err(Error::WrongPassword)));
        assert!(matches!(Store::open(&path, Some(&NoKeyring), Some("wrong")), Err(Error::WrongPassword)));
        assert_eq!(Store::open(&path, None, Some("correct horse")).unwrap().dir, s.dir);
    }

    #[test]
    fn the_keyring_first_then_the_password() {
        let t = temp_dir("both");
        let path = t.join("c.rtd");
        let k = FakeKeyring::default();
        let mut s = Store::create_with_cost(&path, sample(), Some(&k), Some("pw"), TEST_COST).unwrap();
        s.save().unwrap();
        // The keyring opens it without a password.
        Store::open(&path, Some(&k), None).unwrap();
        // Keyring missing or emptied: the password still opens it.
        assert!(matches!(Store::open(&path, Some(&NoKeyring), None), Err(Error::NeedPassword)));
        Store::open(&path, Some(&NoKeyring), Some("pw")).unwrap();
        Store::open(&path, Some(&FakeKeyring::default()), Some("pw")).unwrap();
    }

    #[test]
    fn keyring_only_without_the_keyring_says_why() {
        let t = temp_dir("nokeyring");
        let path = t.join("c.rtd");
        let k = FakeKeyring::default();
        Store::create(&path, sample(), Some(&k), None).unwrap().save().unwrap();
        match Store::open(&path, Some(&NoKeyring), Some("anything")) {
            Err(Error::Keyring(m)) => assert!(m.contains("no keyring service"), "{m}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(Store::open(&path, None, None), Err(Error::Keyring(_))));
        // A keyring service that can't save refuses to create a keyring-only directory.
        assert!(matches!(Store::create(&t.join("d.rtd"), sample(), Some(&NoKeyring), None), Err(Error::Keyring(_))));
    }

    #[test]
    fn slots_are_added_and_removed() {
        let t = temp_dir("slots");
        let path = t.join("c.rtd");
        let k = FakeKeyring::default();
        let mut s = Store::create(&path, sample(), Some(&k), None).unwrap();
        assert!(s.set_password(None, Some(&k)).is_ok(), "removing no password is fine with the keyring");
        assert!(s.remove_keyring(&k).is_err(), "the keyring is the only way in");
        s.set_password_with_cost(Some("first"), TEST_COST, Some(&k)).unwrap();
        s.save().unwrap();
        s.set_password_with_cost(Some("second"), TEST_COST, Some(&k)).unwrap();
        s.save().unwrap();
        assert!(matches!(Store::open(&path, None, Some("first")), Err(Error::WrongPassword)));
        Store::open(&path, None, Some("second")).unwrap();
        Store::open(&path, Some(&k), None).unwrap();
        s.remove_keyring(&k).unwrap();
        s.save().unwrap();
        assert!(k.0.borrow().is_empty(), "the key left the keyring");
        assert!(matches!(Store::open(&path, Some(&k), None), Err(Error::NeedPassword)));
        assert!(s.set_password(None, None).is_err(), "the password is now the only way in");
        s.add_keyring(&k).unwrap();
        s.set_password(None, Some(&k)).unwrap();
        s.save().unwrap();
        Store::open(&path, Some(&k), None).unwrap();
    }

    #[test]
    fn a_password_derived_ahead_opens_the_directory() {
        let t = temp_dir("derived");
        let path = t.join("c.rtd");
        let k = FakeKeyring::default();
        let mut s = Store::create(&path, sample(), Some(&k), None).unwrap();
        assert!(DerivedPassword::with_cost("", TEST_COST).is_err(), "no empty password");
        // Derived on another thread, as the app does, then set here.
        let d = std::thread::spawn(|| DerivedPassword::with_cost("ahead", TEST_COST)).join().unwrap().unwrap();
        s.set_derived_password(Some(d), Some(&k)).unwrap();
        s.save().unwrap();
        Store::open(&path, None, Some("ahead")).unwrap();
        assert!(matches!(Store::open(&path, None, Some("other")), Err(Error::WrongPassword)));
        s.remove_keyring(&k).unwrap();
        assert!(s.set_derived_password(None, None).is_err(), "the password is now the only way in");
    }

    #[test]
    fn a_changed_password_leaves_nothing_the_old_one_opens() {
        let t = temp_dir("rekey");
        let path = t.join("c.rtd");
        let k = FakeKeyring::default();
        let mut s = Store::create_with_cost(&path, sample(), Some(&k), Some("old"), TEST_COST).unwrap();
        s.save().unwrap();
        s.dir.add(s.dir.root, Kind::Group, "g").unwrap();
        s.save().unwrap();
        assert!(backup(&path, 1).exists());
        // The old data key, as anyone with the old password could take it.
        let header = |p: &Path| format::parse_header(&fs::read(p).unwrap()).unwrap();
        let (h, _) = header(&path);
        let SlotKind::Password { salt, cost } = &h.password_slot().unwrap().kind else { unreachable!() };
        let old_key = h.password_slot().unwrap().unwrap(&h.id, &crypto::derive("old", salt, *cost).unwrap()).unwrap();
        // Without the keyring's key, the change is refused and nothing changes.
        assert!(matches!(s.set_password_with_cost(Some("new"), TEST_COST, None), Err(Error::Keyring(_))));
        Store::open(&path, None, Some("old")).unwrap();
        s.set_password_with_cost(Some("new"), TEST_COST, Some(&k)).unwrap();
        s.save().unwrap();
        for p in [path.clone(), backup(&path, 1), backup(&path, 2)] {
            assert!(matches!(Store::open(&p, None, Some("old")), Err(Error::WrongPassword)), "{p:?}");
            Store::open(&p, None, Some("new")).unwrap();
            Store::open(&p, Some(&k), None).unwrap();
            let bytes = fs::read(&p).unwrap();
            let (_, at) = header(&p);
            assert!(format::decrypt_body(&bytes, at, &old_key).is_err(), "the old data key still reads {p:?}");
        }
        // The backups keep what they held: the first save, then the one with "g".
        let top = |n| {
            let b = Store::open(&backup(&path, n), None, Some("new")).unwrap();
            b.dir.children(b.dir.root).len()
        };
        assert_eq!((top(2), top(1)), (1, 2));
    }

    #[test]
    fn a_change_on_disk_is_noticed() {
        let t = temp_dir("concurrent");
        let path = t.join("c.rtd");
        let k = FakeKeyring::default();
        let mut a = Store::create(&path, sample(), Some(&k), None).unwrap();
        a.save().unwrap();
        let mut b = Store::open(&path, Some(&k), None).unwrap();
        b.dir.add(b.dir.root, Kind::Group, "From b").unwrap();
        b.save().unwrap();
        a.dir.add(a.dir.root, Kind::Group, "From a").unwrap();
        assert!(matches!(a.save(), Err(Error::ChangedOnDisk)));
        // Keep both: a copy, then reload; or overwrite.
        a.save_copy(&t.join("copy.rtd")).unwrap();
        assert!(Store::open(&t.join("copy.rtd"), Some(&k), None).unwrap().dir.find("From a").is_ok());
        a.save_anyway().unwrap();
        a.save().unwrap();
        let back = Store::open(&path, Some(&k), None).unwrap();
        assert!(back.dir.find("From a").is_ok() && back.dir.find("From b").is_err());
        // A file removed under us counts as changed too.
        fs::remove_file(&path).unwrap();
        assert!(matches!(a.save(), Err(Error::ChangedOnDisk)));
    }

    /// A `connections.rtd` that is a link into another folder stays one: saves, backups
    /// and the lock go beside the file it leads to (review 2026-12-20 #40).
    #[test]
    fn a_symlinked_directory_file_stays_a_link() {
        let t = temp_dir("symlink");
        let synced = t.join("synced");
        fs::create_dir(&synced).unwrap();
        let real = synced.join("connections.rtd");
        let link = t.join("connections.rtd");
        std::os::unix::fs::symlink("synced/connections.rtd", &link).unwrap();
        let k = FakeKeyring::default();
        // Created through a link that leads nowhere yet.
        let mut s = Store::create(&link, sample(), Some(&k), None).unwrap();
        s.save().unwrap();
        s.dir.add(s.dir.root, Kind::Group, "second").unwrap();
        s.save().unwrap();
        assert_eq!(s.path(), real);
        let mut s = Store::open(&link, Some(&k), None).unwrap();
        s.dir.add(s.dir.root, Kind::Group, "third").unwrap();
        s.save().unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert!(Store::open(&real, Some(&k), None).unwrap().dir.find("third").is_ok());
        assert!(backup(&real, 2).exists() && !backup(&link, 1).exists());
    }

    /// Whether the old password opens any backup of `path`.
    fn old_password_opens_a_backup(path: &Path, old: &str) -> Vec<usize> {
        (1..=BACKUPS).filter(|n| backup(path, *n).exists() && Store::open(&backup(path, *n), None, Some(old)).is_ok()).collect()
    }

    /// A save that couldn't move every backup to the new password says so, and the next
    /// save tries again (review 2026-12-20 #33).
    #[test]
    fn rekeying_the_backups_is_retried_after_an_error() {
        let t = temp_dir("rekey-retry");
        let path = t.join("c.rtd");
        let mut s = Store::create_with_cost(&path, sample(), None, Some("old"), TEST_COST).unwrap();
        for _ in 0..4 {
            s.save().unwrap();
        }
        assert_eq!(old_password_opens_a_backup(&path, "old"), [1, 2, 3]);
        s.set_password_with_cost(Some("new"), TEST_COST, None).unwrap();
        REKEY_FAILS.with(|f| f.set(true));
        assert!(matches!(s.save(), Err(Error::BackupsNotRekeyed(_))));
        Store::open(&path, None, Some("new")).unwrap();
        assert!(!old_password_opens_a_backup(&path, "old").is_empty());
        s.save().unwrap();
        assert_eq!(old_password_opens_a_backup(&path, "old"), Vec::<usize>::new());
        assert!(Store::open(&backup(&path, 4), None, Some("new")).is_ok(), "re-encrypted, not removed");
    }

    /// An ordinary save, which checks the backups once per opening, isn't failed by one it
    /// can't read (left with a warning, as it can't be checked) or by a folder among them
    /// (left alone); a new directory's first save checks none (review 2026-12-20 #33, #90).
    #[test]
    fn backups_that_cant_be_read_dont_fail_a_save() {
        let t = temp_dir("rekey-unreadable");
        let path = t.join("c.rtd");
        let mut s = Store::create_with_cost(&path, sample(), None, Some("pw"), TEST_COST).unwrap();
        for _ in 0..3 {
            s.save().unwrap();
        }
        // On the next save .1 becomes .3: the folder at .2 is passed over.
        fs::set_permissions(backup(&path, 1), fs::Permissions::from_mode(0o000)).unwrap();
        fs::remove_file(backup(&path, 2)).unwrap();
        fs::create_dir(backup(&path, 2)).unwrap();
        let mut s = Store::open(&path, None, Some("pw")).unwrap();
        s.save().unwrap();
        assert!(backup(&path, 3).is_file(), "the unreadable backup stays, unchecked");
        assert!(backup(&path, 2).is_dir(), "the folder stays");
        // However many saves follow, one at the last place too.
        for i in 0..2 * BACKUPS {
            if i == BACKUPS {
                fs::remove_file(backup(&path, BACKUPS)).unwrap();
                fs::create_dir(backup(&path, BACKUPS)).unwrap();
            }
            s.dir.add(s.dir.root, Kind::Group, &format!("g{i}")).unwrap();
            s.save().unwrap();
        }
        assert!([2, BACKUPS].iter().all(|n| backup(&path, *n).is_dir()));
        let top = |n| Store::open(&backup(&path, n), None, Some("pw")).unwrap().dir.children(s.dir.root).len();
        assert_eq!((top(1), top(3), top(4)), (2 * BACKUPS, 2 * BACKUPS - 1, 2 * BACKUPS - 2));
        // A file the user can't read where a new directory's backups go.
        let fresh = t.join("fresh.rtd");
        fs::write(backup(&fresh, 1), b"").unwrap();
        fs::set_permissions(backup(&fresh, 1), fs::Permissions::from_mode(0o000)).unwrap();
        Store::create_with_cost(&fresh, sample(), None, Some("pw"), TEST_COST).unwrap().save().unwrap();
        assert!(backup(&fresh, 1).exists());
    }

    /// A process that ended between saving the file and rekeying its backups leaves
    /// them under the old password: the next process's first save moves them, or
    /// removes them when no key it holds opens them. Another directory's backups stay.
    #[test]
    fn rekeying_the_backups_is_finished_after_a_crash() {
        let t = temp_dir("rekey-crash");
        let path = t.join("c.rtd");
        let k = FakeKeyring::default();
        let mut s = Store::create_with_cost(&path, sample(), Some(&k), Some("old"), TEST_COST).unwrap();
        for _ in 0..3 {
            s.save().unwrap();
        }
        let before: Vec<Vec<u8>> = (1..=2).map(|n| fs::read(backup(&path, n)).unwrap()).collect();
        s.set_password_with_cost(Some("new"), TEST_COST, Some(&k)).unwrap();
        s.save().unwrap();
        // As if the process had ended before the backups were rekeyed.
        for (n, b) in before.iter().enumerate() {
            fs::write(backup(&path, n + 1), b).unwrap();
        }
        let other = t.join("other.rtd");
        Store::create_with_cost(&other, Directory::new(), None, Some("old"), TEST_COST).unwrap().save().unwrap();
        fs::copy(&other, backup(&path, 5)).unwrap();
        assert_eq!(old_password_opens_a_backup(&path, "old"), [1, 2, 5]);
        // Opened by the password alone: only the new data key is held.
        let mut s = Store::open(&path, None, Some("new")).unwrap();
        s.save().unwrap();
        // Only the other directory's file still opens with it: not this one's to change.
        assert_eq!(old_password_opens_a_backup(&path, "old"), [5]);
        assert!(!backup(&path, 2).exists() && !backup(&path, 3).exists());
        assert_eq!(fs::read(backup(&path, 5)).unwrap(), fs::read(&other).unwrap());
        // Opened by the keyring, with nothing stale: the next save changes no backup.
        let mut s = Store::open(&path, Some(&k), None).unwrap();
        let kept: Vec<Option<Vec<u8>>> = (2..=BACKUPS).map(|n| fs::read(backup(&path, n - 1)).ok()).collect();
        s.save().unwrap();
        assert_eq!((2..=BACKUPS).map(|n| fs::read(backup(&path, n)).ok()).collect::<Vec<_>>(), kept);
    }

    /// A password changed elsewhere (`rustytsc --directory-password` while the app holds
    /// the directory open) is never undone by saving this version over it; a password
    /// changed here, whose save then found the file changed, still saves (review
    /// 2026-12-20 #5).
    #[test]
    fn a_password_changed_elsewhere_is_not_undone() {
        let t = temp_dir("keys-changed");
        let path = t.join("c.rtd");
        let k = FakeKeyring::default();
        let mut app = Store::create_with_cost(&path, sample(), Some(&k), Some("leaked"), TEST_COST).unwrap();
        app.save().unwrap();
        let mut cli = Store::open(&path, Some(&k), None).unwrap();
        cli.set_password_with_cost(Some("new"), TEST_COST, Some(&k)).unwrap();
        cli.save().unwrap();
        app.dir.add(app.dir.root, Kind::Group, "edited").unwrap();
        assert!(matches!(app.save(), Err(Error::KeysChangedOnDisk)));
        assert!(matches!(app.save_anyway(), Err(Error::KeysChangedOnDisk)));
        assert!(matches!(Store::open(&path, None, Some("leaked")), Err(Error::WrongPassword)));
        Store::open(&path, None, Some("new")).unwrap();
        // A copy of this version can still be saved, which the leaked password doesn't
        // open: only the keyring does (review 2026-12-20 #5, fix review).
        let copy = t.join("copy.rtd");
        app.save_copy_keyring_only(&copy, &k).unwrap();
        assert!(matches!(Store::open(&copy, None, Some("leaked")), Err(Error::Keyring(_))));
        assert!(Store::open(&copy, Some(&k), None).unwrap().dir.find("edited").is_ok());
        assert!(matches!(app.save_copy_keyring_only(&copy, &k), Err(Error::Exists(_))));
        let alone = Store::create_with_cost(&t.join("alone.rtd"), sample(), None, Some("pw"), TEST_COST).unwrap();
        assert!(matches!(alone.save_copy_keyring_only(&t.join("alone-copy.rtd"), &k), Err(Error::Invalid(_))));
        // The password changed here, an ordinary change elsewhere: Keep Mine saves.
        let mut app = Store::open(&path, Some(&k), None).unwrap();
        let mut other = Store::open(&path, Some(&k), None).unwrap();
        other.dir.add(other.dir.root, Kind::Group, "other").unwrap();
        other.save().unwrap();
        app.set_password_with_cost(Some("mine"), TEST_COST, Some(&k)).unwrap();
        assert!(matches!(app.save(), Err(Error::ChangedOnDisk)));
        app.save_anyway().unwrap();
        Store::open(&path, None, Some("mine")).unwrap();
        // A file removed under us changed no password.
        fs::remove_file(&path).unwrap();
        assert!(matches!(app.save(), Err(Error::ChangedOnDisk)));
        app.save_anyway().unwrap();
    }

    #[test]
    fn backups_keep_the_last_five() {
        let t = temp_dir("backups");
        let path = t.join("c.rtd");
        let k = FakeKeyring::default();
        let mut s = Store::create(&path, Directory::new(), Some(&k), None).unwrap();
        for i in 0..8 {
            s.dir.add(s.dir.root, Kind::Group, &format!("g{i}")).unwrap();
            s.save().unwrap();
        }
        for n in 1..=BACKUPS {
            let b = Store::open(&backup(&path, n), Some(&k), None).unwrap();
            assert_eq!(b.dir.children(b.dir.root).len(), 8 - n, "backup {n}");
            assert_eq!(fs::metadata(backup(&path, n)).unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert!(!backup(&path, BACKUPS + 1).exists());
        let left: Vec<_> = fs::read_dir(&t).unwrap().filter_map(Result::ok).map(|e| e.file_name()).filter(|n| n.to_string_lossy().ends_with(".tmp")).collect();
        assert!(left.is_empty(), "{left:?}");
    }

    /// A save that fails leaves every backup, however often it is tried: before the new
    /// file is written nothing is touched, and after that the same version isn't backed up
    /// twice.
    #[test]
    fn saves_that_fail_keep_the_backups() {
        let t = temp_dir("backups-kept");
        let path = t.join("c.rtd");
        let k = FakeKeyring::default();
        let mut s = Store::create(&path, Directory::new(), Some(&k), None).unwrap();
        for i in 0..8 {
            s.dir.add(s.dir.root, Kind::Group, &format!("g{i}")).unwrap();
            s.save().unwrap();
        }
        let files = || -> Vec<Vec<u8>> { (1..=BACKUPS).map(|n| fs::read(backup(&path, n)).unwrap()).collect() };
        let before = files();
        // Files may be renamed but none made larger, as on a full disk: a child process,
        // whose limit is its own.
        let run = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "store::tests::fail_saves_for_want_of_space", "--ignored"])
            .env("RUSTYTSC_TEST_FULL_DISK", &path)
            .output()
            .unwrap();
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stdout));
        assert_eq!(files(), before);
        assert!(fs::read_dir(&t).unwrap().flatten().all(|e| e.path().extension().is_some_and(|x| x != "tmp")));
        // The last step alone fails (or the process ends before it): the version saved is
        // in .1 by then, once, however many tries follow.
        for _ in 0..2 * BACKUPS {
            rotate_backups(&path).unwrap();
        }
        let after = files();
        assert_eq!(after[0], fs::read(&path).unwrap());
        assert_eq!(after[1..], before[..BACKUPS - 1]);
        s.save().unwrap();
        assert_eq!(files(), after);
        s.save().unwrap();
        assert_eq!(files()[1..], after[..BACKUPS - 1]);
    }

    /// Not a test of its own: the part of the one above that runs with no room to write.
    #[test]
    #[ignore = "run by saves_that_fail_keep_the_backups"]
    fn fail_saves_for_want_of_space() {
        let Some(path) = std::env::var_os("RUSTYTSC_TEST_FULL_DISK").map(PathBuf::from) else { return };
        let bytes = fs::read(&path).unwrap();
        // Room for a part of the file only; past it a write fails (EFBIG) instead of
        // ending the process.
        let part = libc::rlimit { rlim_cur: bytes.len() as u64 / 2, rlim_max: bytes.len() as u64 / 2 };
        unsafe {
            libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
            assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &part), 0);
        }
        let mut s = Store::create(&path.with_extension("other"), Directory::new(), Some(&FakeKeyring::default()), None).unwrap();
        s.path = path;
        s.on_disk = Some(crypto::sha256(&bytes));
        for i in 0..40 {
            s.dir.add(s.dir.root, Kind::Group, &format!("a group with a name {i}")).unwrap();
        }
        for _ in 0..2 * BACKUPS {
            assert!(matches!(s.save(), Err(Error::Io(..))));
        }
    }

    /// What a save that was ended midway left is no hindrance to the next one, and goes;
    /// other files beside the directory stay.
    #[test]
    fn leftovers_of_ended_saves_are_removed() {
        let t = temp_dir("leftovers");
        let path = t.join("c.rtd");
        let k = FakeKeyring::default();
        let mut s = Store::create(&path, sample(), Some(&k), None).unwrap();
        s.save().unwrap();
        // The names an earlier rustytsc made with this process's number, counting from 0.
        let pid = std::process::id();
        for n in 0..2000 {
            fs::write(t.join(format!("c.rtd.{pid}-{n}.tmp")), b"cut sh").unwrap();
        }
        fs::write(t.join("c.rtd.3.7-00c0ffee00c0ffee.tmp"), b"").unwrap();
        let others = ["c.rtd.tmp", "c.rtd.old.tmp", "c.rtd.2025-notes.tmp", "c.rtd.9.7-1.tmp", "c.rtd.copy-7-1.tmp", "other.rtd.7-1.tmp", "c.rtd.7-1"];
        for o in others {
            fs::write(t.join(o), b"").unwrap();
        }
        s.save().unwrap();
        let mut left: Vec<String> = fs::read_dir(&t).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        left.sort();
        let mut want: Vec<&str> = others.into_iter().chain(["c.rtd", "c.rtd.1", "c.rtd.lock"]).collect();
        want.sort();
        assert_eq!(left, want);
    }

    #[test]
    fn two_writers_never_share_a_temporary_file() {
        let t = temp_dir("writers");
        let path = t.join("c.rtd");
        let k = FakeKeyring::default();
        Store::create(&path, Directory::new(), Some(&k), None).unwrap();
        // Two writers at once (the app and `rustytsc --import`, say): each file written
        // is whole, and the last one is what stays.
        let writers: Vec<_> = (0..4)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    for j in 0..20 {
                        write_atomic(&path, format!("writer {i} write {j} ").repeat(500).as_bytes()).unwrap();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        let text = String::from_utf8(fs::read(&path).unwrap()).unwrap();
        let first = text.split(' ').take(4).collect::<Vec<_>>().join(" ") + " ";
        assert_eq!(text, first.repeat(500));
    }

    #[test]
    fn a_damaged_file_never_opens_and_the_backup_does() {
        let t = temp_dir("damaged");
        let path = t.join("c.rtd");
        let k = FakeKeyring::default();
        let mut s = Store::create(&path, sample(), Some(&k), None).unwrap();
        s.save().unwrap();
        s.save().unwrap();
        let mut bytes = fs::read(&path).unwrap();
        let n = bytes.len();
        bytes[n - 20] ^= 1;
        fs::write(&path, &bytes).unwrap();
        assert!(matches!(Store::open(&path, Some(&k), None), Err(Error::Tampered)));
        fs::write(&path, &bytes[..n / 2]).unwrap();
        assert!(Store::open(&path, Some(&k), None).is_err());
        fs::write(&path, b"").unwrap();
        assert!(matches!(Store::open(&path, Some(&k), None), Err(Error::NotADirectory)));
        Store::open(&backup(&path, 1), Some(&k), None).unwrap();
    }

    /// A file too large to be a directory is refused before it is read (review
    /// 2026-12-20 #36).
    #[test]
    fn a_huge_file_is_not_read() {
        let t = temp_dir("huge");
        let path = t.join("huge.rtd");
        fs::File::create(&path).unwrap().set_len(MAX_FILE + 1).unwrap();
        match Store::open(&path, None, Some("pw")) {
            Err(Error::Invalid(m)) => assert!(m.contains("too large"), "{m}"),
            other => panic!("{other:?}"),
        }
    }

    /// What couldn't be opened again isn't written, and pushes no backup out (review
    /// 2026-12-26 #11).
    #[test]
    fn a_directory_too_large_to_open_is_not_written() {
        let t = temp_dir("too-large");
        let path = t.join("c.rtd");
        let k = FakeKeyring::default();
        let mut s = Store::create(&path, sample(), Some(&k), None).unwrap();
        s.save().unwrap();
        s.save().unwrap();
        let there = || {
            let mut all: Vec<_> = fs::read_dir(&t).unwrap().map(|e| e.unwrap().path()).map(|p| (p.clone(), fs::read(p).unwrap())).collect();
            all.sort();
            all
        };
        let before = there();
        let (small, root) = (s.dir.clone(), s.dir.root);
        // As large as it may be: all of the file but the notes, then the notes.
        let rest = fs::metadata(&path).unwrap().len() + r#""notes":"","#.len() as u64;
        s.dir.get_mut(root).unwrap().notes = "x".repeat((MAX_FILE - rest) as usize);
        s.check_size().unwrap();
        s.dir.get_mut(root).unwrap().notes.push('x');
        let refused = |r: Result<(), Error>| assert!(matches!(&r, Err(Error::Invalid(m)) if m.contains("larger than can be opened")), "{r:?}");
        refused(s.save());
        refused(s.save_anyway());
        refused(s.save_copy(&t.join("copy.rtd")).map(drop));
        refused(s.save_copy_keyring_only(&t.join("copy.rtd"), &k).map(drop));
        refused(Store::export_with_cost(&t.join("export.rtd"), s.dir.clone(), "pw", TEST_COST).map(drop));
        assert!(there() == before, "nothing on disk changed");
        // Once it fits, it saves.
        s.dir = small;
        s.save().unwrap();
    }

    #[test]
    fn create_refuses_an_existing_file_and_no_way_in() {
        let t = temp_dir("create");
        fs::write(t.join("x.rtd"), b"").unwrap();
        assert!(matches!(Store::create(&t.join("x.rtd"), Directory::new(), Some(&FakeKeyring::default()), None), Err(Error::Exists(_))));
        assert!(matches!(Store::create(&t.join("y.rtd"), Directory::new(), None, None), Err(Error::Invalid(_))));
    }

    #[test]
    fn export_has_a_password_slot_only() {
        let t = temp_dir("export");
        let path = t.join("e.rtd");
        let written = Store::export_with_cost(&path, sample(), "pw", TEST_COST).unwrap();
        assert_eq!(written, crypto::sha256(&fs::read(&path).unwrap()));
        let s = Store::open(&path, Some(&FakeKeyring::default()), Some("pw")).unwrap();
        assert!(s.has_password() && !s.has_keyring());
    }

    #[test]
    fn export_replaces_a_file_through_a_new_one() {
        // Review 2026-12-20 #80: export refused a file already there, so the launcher
        // deleted the old export first, and lost it when the new one then failed. Now
        // the new file is renamed over the old one, and nothing else is left beside it.
        let t = temp_dir("export-over");
        let path = t.join("e.rtd");
        fs::write(&path, b"the earlier export").unwrap();
        Store::export_with_cost(&path, sample(), "pw", TEST_COST).unwrap();
        assert!(Store::open(&path, None, Some("pw")).is_ok());
        assert_eq!(fs::read_dir(&t).unwrap().count(), 1);
    }

    #[test]
    fn open_bytes_opens_the_bytes_given() {
        // Review 2026-12-20 #85: a caller checks the bytes it read, then opens those.
        let t = temp_dir("open-bytes");
        let path = t.join("e.rtd");
        Store::export_with_cost(&path, sample(), "pw", TEST_COST).unwrap();
        let bytes = fs::read(&path).unwrap();
        fs::write(&path, b"swapped").unwrap();
        let s = Store::open_bytes(&path, &bytes, None, Some("pw")).unwrap();
        assert!(s.dir.find("Servers/pc").is_ok());
        assert!(Store::open(&path, None, Some("pw")).is_err());
    }

    #[test]
    fn the_default_path_follows_xdg() {
        let p = default_path();
        assert!(p.is_absolute(), "{p:?}");
        assert!(p.ends_with("rustytsc/connections.rtd"), "{p:?}");
    }
}
