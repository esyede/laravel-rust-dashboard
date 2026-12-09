# Public API (`/api/v1`)

Team-scoped REST API with Bearer tokens. JSON in, JSON out. Every endpoint is
in `src/routes/api.rs`; this document is the reference. The API is read-only
for now (`/me`, the team and its members); team modules you add register their
own endpoints there.

## Authentication

```http
Authorization: Bearer sk_…
```

- A token is created in the web app: **Team → Settings → API tokens** (requires
  the team owner or an `admin` member).
- The raw value (`sk_` + 64 hex characters) is shown **once**; only a SHA-256
  hash is stored. Lost tokens cannot be recovered — revoke and create a new one.
- Tokens are scoped to **one team** and act with the creator's **current**
  effective permissions in that team (no scopes in v1).
- A team holds at most 5 working tokens at once by default (Admin › Settings ›
  Features › API, or the team's plan); revoked and expired ones do not count.
- Removing a member from the team (or the member leaving), or changing their
  role to one that cannot manage settings (`editor`, `viewer`), auto-revokes
  that member's tokens for the team. Deleting a team removes its tokens. A suspended
  user's tokens stop working.

## Rate limit

60 requests per minute per token by default (Admin › Settings › Features ›
API), and 300 per minute shared by all of a team's tokens (same place, or the
team's plan). Every answer carries `X-RateLimit-Limit` and
`X-RateLimit-Remaining`. Past the limit the answer is a plain-text `429 Too Many
Requests` (not the JSON envelope) with `Retry-After` and `X-RateLimit-Reset`.
The per-token limit is checked first, before the token and before the API
switch; the team limit once the token is accepted. The headers show the
per-token quota, or the team's on a 429 from the team limit.

## Errors

All errors use one envelope:

```json
{
  "error": {
    "message": "human readable text",
    "code": "machine_key",
    "details": { "field": "validation message" }
  }
}
```

`details` is present only on `422` validation errors (one message per field).

| Status | Code | Meaning |
|---|---|---|
| 401 | `unauthorized` | missing, unknown, revoked or expired token |
| 403 | `not_entitled` | the team's plan does not include the API |
| 403 | `forbidden` | token lacks the permission for a write (reserved for write endpoints) |
| 404 | `not_found` | missing row, a team outside the token's team, or the API switched off |
| 422 | `validation_failed` | invalid input (see `error.details`; reserved for write endpoints) |
| 500 | `server_error` | unexpected failure |

## Pagination

List endpoints return:

```json
{ "data": [ … ], "meta": { "page": 1, "per_page": 20, "total": 57 } }
```

Pass `?page=N` to page through results (20 items per page). Single resources
return `{ "data": { … } }`. Times are UTC, written as `"YYYY-MM-DD HH:MM:SS"`.

## Endpoints

The `{team}` in every path must equal the token's team — anything else is a
`404`, even for teams that exist.

### GET /api/v1/me

The token owner and the token's team.

```bash
curl -H "Authorization: Bearer $TOKEN" https://example.test/api/v1/me
```

```json
{
  "data": {
    "id": 1,
    "name": "Budi",
    "email": "budi@example.com",
    "locale": "en",
    "team": { "id": 1, "name": "Acme Inc" }
  }
}
```

### GET /api/v1/teams/{team}

```bash
curl -H "Authorization: Bearer $TOKEN" https://example.test/api/v1/teams/1
```

```json
{
  "data": {
    "id": 1,
    "name": "Acme Inc",
    "owner_id": 1,
    "members_count": 3,
    "created_at": "2026-11-08 09:00:00"
  }
}
```

### GET /api/v1/teams/{team}/members

Members with their role (`owner` / `admin` / `editor` / `viewer`) and the
permission flags derived from it.

```bash
curl -H "Authorization: Bearer $TOKEN" https://example.test/api/v1/teams/1/members
```

```json
{
  "data": [
    {
      "id": 1,
      "name": "Budi",
      "email": "budi@example.com",
      "owner": true,
      "role": "owner",
      "permissions": { "manage_members": true, "manage_settings": true },
      "joined_at": "2026-11-08 09:00:00"
    }
  ],
  "meta": { "page": 1, "per_page": 20, "total": 1 }
}
```

---

[← Back to README](../README.md)
