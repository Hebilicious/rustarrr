# Shadow deployment template

Generic Kustomize base for deploying `rustarrr` in shadow mode beside existing `*arr` instances. Keep cluster-specific namespaces, storage classes, ingress, media volume bindings, and secrets in your separate operator repository.

## Safety invariants

- `RUSTARRR_SHADOW_MODE=true` is pinned in the container `env` block (overriding `envFrom`). At runtime `rustarrr` rejects invalid values or `RUSTARRR_URL` forwarding combinations at startup and refuses `download.grab`, `download.magnet`, `download.cancel`, `library.import`, `library.remove`, `subtitle.get`, and `subtitle.sync`.
- The `/media` volume mount and PVC reference both set `readOnly: true`.
- The container runs as non-root UID/GID `65532` (`distroless/cc-debian13:nonroot`) with `readOnlyRootFilesystem: true`, dropped Linux capabilities, and a writable `/data` PVC only.

## Usage in an operator overlay

1. Replace the placeholder digest in `images[].digest` with the multi-arch OCI index digest published by `.github/workflows/container.yml`.
2. Provision `Secret/rustarrr-secrets` externally using `deploy/shadow/secrets.env.example` as the key reference.
3. Patch `namespace`, `storageClassName`, and the `media` volume binding in your Kustomize overlay:

```yaml
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization

namespace: your-namespace

resources:
  - https://github.com/Hebilicious/rustarrr//deploy/shadow?ref=main

images:
  - name: ghcr.io/hebilicious/rustarrr
    digest: sha256:<published-index-digest>
```
