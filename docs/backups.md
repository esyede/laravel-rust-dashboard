# Backups and Restore

Switch on **Backup** in Admin › Settings › Features and open its settings to
choose the disk:

| Disk | Where archives go |
| --- | --- |
| `local` | `storage/app/private/backups` on the server (the default) |
| `s3` | an S3-compatible bucket: AWS S3, Cloudflare R2, MinIO, … |
| `gdrive` | a folder in a Google Drive (see below) |

`s3` and `gdrive` keep the archives off the server; prefer one of them in
production. The settings modal shows only the chosen disk's fields, and
**Test connection** writes, finds and deletes a small file in the backup
folder, so a wrong key or bucket shows before the first backup (the s3 test
uses the values as filled in, saved or not).

The scheduler runs `laravel app:backup` on `BACKUP_SCHEDULE` (default
`30 2 * * *`) and keeps the newest archives (7 by default, set in the same
modal). Admin › Backups lists them, runs one now, downloads and deletes.

## What a backup holds

Each `backup-YYYYMMDD-HHMMSS.zip` holds `database/<table>.jsonl` (every row,
read through the query builder, so no `pg_dump` or `mysqldump` is needed)
and `manifest.json`. Tables are read one after another: run backups in quiet
hours.

**Uploads are incremental** on every disk: each file (KYC photos, banner and
news images) is stored once as `backups/blobs/<sha256>`, and a run only sends
the files no kept backup has yet. `backup-….json` beside each archive lists
the blobs it needs; pruning or deleting an archive deletes the blobs no other
archive needs. Every backup still restores on its own, and **Download**
builds a self-contained zip with the uploads inside.

## S3

Fill in the access key, secret, region, bucket and, for a service other than
AWS, the endpoint and path-style addressing in the Backup settings; they are
stored in the database (the secret encrypted with `APP_KEY`). An empty field
falls back to the environment, the same variables the uploads disk reads:

```ini
AWS_ACCESS_KEY_ID=
AWS_SECRET_ACCESS_KEY=
AWS_DEFAULT_REGION=us-east-1
AWS_BUCKET=
AWS_ENDPOINT=                       # R2: https://<account-id>.r2.cloudflarestorage.com, MinIO: http://minio:9000
AWS_USE_PATH_STYLE_ENDPOINT=true    # path-style URLs (MinIO needs them)
```

A bucket of its own keeps the backups apart from the uploads. Keep it
private.

## Google Drive

Google requires every app that reaches Drive to have its own OAuth client,
and its name is what Google's sign-in page shows. The starter kit ships none:
as the developer of your app, make one once (free, about 5 minutes) with the
app owner's Google account:

1. [Create a project](https://console.cloud.google.com/projectcreate) in the Google Cloud Console.
2. [Enable the Google Drive API](https://console.cloud.google.com/apis/library/drive.googleapis.com).
3. [Branding](https://console.cloud.google.com/auth/branding): *Get started*, the app name users
   will see, a support email, Audience *External*, a contact email, *Create*. Leave *App domain*
   and *Authorized domains* empty (localhost is refused there and none is needed).
4. [Audience](https://console.cloud.google.com/auth/audience): *Publish app* so the status is
   *In production* (in *Testing* the connection drops every 7 days). The `drive.file` scope
   (only the files the app makes) needs no Google verification.
5. [Create a client](https://console.cloud.google.com/auth/clients/create) of type **Desktop app**
   (no redirect URI needed).
6. Put its Client ID and secret in the environment as `GDRIVE_CLIENT_ID` and
   `GDRIVE_CLIENT_SECRET`. An installation can instead save its own client in the Backup
   settings (which shows these same steps); a client saved there takes precedence.

Every installation then only clicks **Connect Google Drive**: Google's
sign-in opens in a new tab; pick the account, allow access, copy the
`http://127.0.0.1/?state=…&code=…` address Google lands on (the page does not
load), paste it back and **Confirm**. The app makes a `<app name>_backup`
folder in My Drive and switches backups on with Google Drive as their disk.
The token and folder live in the settings table (the token encrypted with
`APP_KEY`), so the connection moves with the database.

## APP_KEY

**`APP_KEY` is not in the archive.** 2FA secrets, KYC photos and stored keys
are encrypted with it: keep it in a password manager, apart from the backups,
and restore with the same key.

## Restore

```bash
# a backup on the backup disk, or a downloaded .zip
laravel app:restore backup-20261202-023000.zip
laravel app:restore /path/to/backup-20261202-023000.zip --force   # no prompt
```

`app:restore` runs the migrations, then replaces every row in one transaction
(a failure leaves the database as it was) and writes the uploads back to the
uploads disk: from the zip when it carries them (a download), else from the
blobs on the backup disk (checked before anything is replaced).

Stop every app server first: running servers announce themselves in the
database, and `app:restore` refuses while any is up (one that died stops
counting within 90 seconds; `--while-running` overrides). Start the app again
afterwards.

---

[← Back to README](../README.md)
