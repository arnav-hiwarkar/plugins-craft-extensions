# Plugin installs and updates

Installed releases never change. All store metadata is in one file, written by one rename.

## Layout

| Path | What |
|---|---|
| `<suite>/plugins/<id>/<digest>/` | One installed release, named by its bundle digest. Holds `.leases/`, which is outside the digest. |
| `<suite>/plugins/.tmp/` | Unpacking and deleting happen here. Anything left in it is garbage. |
| `<suite>/plugins/.data/<id>/` | The plugin's data. One folder per id, shared by all its releases. |
| `<suite>/store.json` | All metadata. It has a required `schema` (1). Per plugin: an installation id (new for every install after an uninstall), the current digest and every recorded release (`{digest: {version, origins}}`). Per app: each plugin's approved version and digest, grants, the full-access choice and enabled. Plus quarantine records keyed by (app, id, digest) and the generation counter. |
| `<suite>/store.lock` | The one store lock. |
| `<suite>/store.created` | Written once the store exists, so a missing `store.json` is an error, never a new store. |
| `<suite>/apps/<app>/.runs/` | Crash markers for the app's running processes. |

## Rules

1. **One change.** Every operation takes the store lock exclusively and reads `store.json`. It changes the
   store in memory, collects garbage, and writes the file back: a temporary file in the same folder, fsync,
   rename, fsync of the folder. Then it releases the lock. Nothing is written, and nothing is collected, if the
   operation fails or if `store.json` is unreadable, invalid, lacks its schema, or is missing after
   `store.created` was written. The first change writes an empty store (and `store.created`) before it
   publishes anything. There are no intents, no replay and no other metadata files.
2. **Publish before naming.** An install unpacks or copies into `.tmp/<random>/`, then hashes and checks
   those bytes. It syncs every file and folder, creates and syncs `<id>/` when needed, renames to
   `<id>/<digest>/`, and syncs `<id>/`. Only then does the same change record the release, add its origin to
   the release's origins, and make the release current. A crash between the rename and the metadata write
   leaves an orphan folder that no metadata names. The next change collects it. Installing the same bytes
   again only adds the new origin.
3. **Approve.** In one change, the store reads the digest folder and checks that its files hash to its name
   (and to the digest the sheet showed). It checks that the plugin is still installed, in the installation the
   sheet showed, and that the digest is one of its recorded releases. It checks revocations against every recorded origin. Then it writes the
   consent and the full-access choice together and clears this app's quarantine for the plugin.
4. **Load.** `Registry::approved` takes the store lock shared and reads `store.json` for a fresh consent.
   It checks that the plugin is still installed, takes the lease under that lock, then releases it. Next it
   hashes the folder and checks grants, full access and revocations against the manifest and origins it just
   read. The returned `Bundle` and every clone of it hold the lease. Wasm bytes and native helpers read the
   leased digest folder directly. A bundle without a lease, such as a development folder, runs its native
   helper from a private copy checked against the digest.
5. **Update.** `install_and_rebind` publishes the new release from the private verified download. In the
   same change, it moves every app whose enabled consent covers the new manifest: every permission granted,
   full access chosen if the plugin has only a native build, and not quarantined. For the other apps,
   `pending(id)` returns the new release. They keep their approved release until they approve the new one,
   on a consent sheet bound to its digest.
6. **Rollback.** `roll_back(id, digest)` makes an older recorded release current and moves every covered app
   onto it, in one change. If no older release is recorded, the manager reinstalls the verified kept
   download with `install_and_rebind`.
7. **Collect.** In every change, the store deletes each digest folder that no consent and no current release
   names and that no held lease protects. Its record leaves `store.json` in the same write, together with
   quarantine records for it, and the folder is deleted after the write by renaming it into `.tmp/`. A lease
   file nobody holds a lock on is stale and does not count. Every lease of every folder, named or not, is read
   first. If any of them cannot be read, nothing is deleted.
8. **Uninstall.** One change removes the plugin's record, every app's consent for it and its quarantine
   records. A sheet shown before the uninstall then finds nothing to approve. A reinstall starts a new
   installation with no consents, so that sheet stays refused even when the same bytes come back. A folder a running app still leases stays on disk but is invisible. A later change collects it.
9. **Quarantine.** A helper that keeps crashing quarantines exactly (app, id, the digest it loaded). A run that
   ended without a clean quit quarantines each unsandboxed plugin at the digest its marker recorded:
   `mark_running` takes each plugin id with the digest of the bundle it runs. The change that records the
   quarantines also checks and records the marker as consumed. So neither a marker left by a crash after the
   commit nor two recoveries at once count it twice.
10. **Convert.** The store converts an older layout once, under the store lock. It only does so when no store
    was ever created here and there is positive evidence of an old layout: a per-app `state.json`, a
    `<plugins>/<id>/.current`, a mutable `<plugins>/<id>/plugin.json`, or folders an old install or
    conversion left. Bare digest folders never count.
    - It copies each mutable `<plugins>/<id>/` bundle, and any `.convert-*` or `.replaced-*` folder, through
      `.tmp/` into `<id>/<digest>/`. Each copy is published like an install, and an identical digest folder
      is reused. Legacy files are never moved.
    - It then reads the per-app `state.json` files, `.current`, `.origin.json` (one record or a list) and old
      quarantines, and writes `store.json` last. Only after that does it delete the legacy files.
    - Any failed copy, sync, read or folder listing stops the conversion. Nothing is committed, the legacy
      layout stays as it was, and the next change runs the same conversion again.
    - Old `.intent.json` files are dropped, not replayed.

## Compatibility

A release says which apps run it: `api` (the plugin API it was built for; 0 means 1) and `apps` (app id to semver
range; empty means every app). An app runs it when `api <= App.api` and its version is in its range
(`craft_ext_store::App::runs`, `runs_release`). The reasons the manager shows are `Incompatible`'s text:
"Needs EffectCraft 0.10 or later", "Built for a newer plugin API (3; this app has 2)", "Not made for PhotoCraft".

- The manager offers, installs and updates to the newest release that at least one app in scope can run. A newer
  release no app in scope can run shows as `Card.held` (Updates, detail); a card with nothing runnable carries
  `Card.incompatible` and cannot be installed. `Plugin.cannot_run` lists the apps that cannot turn the installed
  release on.
- An update only some apps can run installs a new digest and moves only those apps; the rest keep the digest
  they approved, and it is not their `pending` update. An update none of them can run is refused with its
  reason and installs nothing.
- `Registry::for_app_at(suite, &App)` knows the app's version: install (file or store) is refused when none of
  the apps it knows (itself plus `know_apps`) runs the manifest, and approval is refused when this app cannot.
  Each change records the app's version in `store.json` (`seen`), so changes made by other apps or the
  launcher move it only onto releases it runs. An app whose version is unknown moves only onto releases with
  no `apps` ranges. The host still checks `Manifest::supports` at load.

## API (`craft_ext_store::Registry`)

- `bundles()`, `bundle(id)`: the release this app loads.
- `current(id)`: the release the store offers.
- `versions(id)`: every recorded release, oldest first.
- `version(id, digest)`: one recorded release.
- `origins(id)`, `origin(id)`: where the current release came from.
- `pending(id)`: the current release, when this app approved another one and its consent does not cover the
  current one.
- `approve(&bundle)`, `approve_digest(&bundle, shown)`, `approve_choosing(&bundle, shown, unsandboxed)`: the
  bundle must come from this registry (`current`, `version`, `bundle`, `pending`, an install) or carry the
  installation its sheet showed (`Bundle::shown_in`); `Bundle::installation()` reads it.
- `install`, `install_from_store`, `install_and_rebind(archive, origin)`, `rebind(id)`,
  `roll_back(id, digest)`, `uninstall(id)`, `disable(id)`.
- `approved(&bundle)`: the load check. It holds a lease. `revocation_of(&bundle)` uses the origins recorded
  for that bundle's digest.
- `protected_paths(id)` includes `store.json`, its lock and its staging file.
