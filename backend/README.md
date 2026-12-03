# TypeWords account backend

The service uses Axum, SQLx and SQLite. TypeWords still builds to static files. Set `NUXT_PUBLIC_ACCOUNT_SYNC=true` when generating the account-enabled frontend. Deploy the frontend and the API at the same origin, under `/typewords/` and `/typewords/api/`. A build without that setting retains the existing local operation.

## Run locally

```sh
TW_ORIGIN=http://localhost:19553 TW_DATABASE=/tmp/typewords-test.sqlite \
  cargo run --locked -- serve
TW_DATABASE=/tmp/typewords-test.sqlite cargo run --locked -- invite
```

Serve the static frontend at `http://localhost:19553/typewords/` and proxy the API to `127.0.0.1:8092`. Keep the browser at that exact origin. The development origin can use HTTP on localhost. Production requires HTTPS. An HTTPS IP address uses invitation codes and passwords. Set `TW_PASSWORD_LOGIN=true` to test this mode locally or to keep password accounts usable when moving the same database to a domain.

## Deploy on Alibaba ECS

1. Verify that the configured HTTPS address reaches the Alibaba TypeWords ingress directly. Use that origin in `TW_ORIGIN` and when generating the frontend. Authentication is tied to this origin. On an IP deployment, configure a per-client limit on `POST /typewords/api/auth/password` at the reverse proxy. The application rate limits repeated attempts on the same account and bounds concurrent Argon2id work.
2. Build and start the API using `docker compose up -d --build` from this directory. The container has no published host port and persists SQLite in the private Docker volume. In the TypeWords virtual host include `nginx-location.conf` ahead of the static routing. Back up the shared Nginx configuration, validate and reload it. Check `/typewords/api/healthz`, the frontend, Word Atlas and Headscale.
3. Generate an invite with `docker compose exec -T typewords-api typewords-server invite`. Each code is valid for one registration for 24 hours. Share codes separately from deployment logs.
4. Take a consistent SQLite backup with `docker compose exec -T typewords-api typewords-server backup /data/typewords-backup.sqlite`. Use a fresh filename per backup, copy it out to a restricted location, and verify it against a separate service instance before replacing live data. Keep the original volume when reverting the frontend or service image.

## Accounts and learning data

Register with an invite, then use **Settings → Account sync**. On a passkey deployment, create a device code to add a new passkey. On a password deployment, use the same account and password on each device. Save the recovery code shown at registration. Recovery replaces the account credential, closes existing sessions, and issues a new recovery code.

Each browser profile has one local TypeWords dataset. Use separate browser profiles for different accounts. The first synchronization on a device requires explicit confirmation. A stale write returns the current cloud version, preserving the local changes for a decision. Choosing the cloud version retains a downloadable JSON snapshot of the prior local data. Manual ZIP export and import still work. Audio files are packaged in ZIP and stay local during account sync.

Before moving from the IP entry to the HTTPS hostname, export a ZIP from the old entry. On the new entry, import the ZIP before choosing to upload the browser data on the first synchronization. Browser settings specific to this device, such as navigation layout and tutorial state, stay local.

Leave both `TW_WECHAT_APP_ID` and `TW_WECHAT_APP_SECRET` empty until a service account can perform webpage authorization for the production hostname. The two fields are required together. Register the verified host in the official WeChat administration UI. An already signed-in user can issue a WeChat link code and redeem it from the WeChat browser; ordinary Chrome and Edge use passkeys.
