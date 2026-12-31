# Release Signing (macOS)

The release workflow signs and notarizes the macOS build. Everything it needs comes from Apple credentials stored once in the repository settings; the workflow itself never contains key material. This page is the one-time operator setup for those credentials and explains what the workflow does with them.

## One-time Apple setup

### 1. Apple Developer Program

Join the Apple Developer Program at [developer.apple.com](https://developer.apple.com/programs/). The Developer ID Application certificate can only be created by the account holder, so the account holder must perform the certificate steps below.

### 2. Developer ID Application certificate

1. Sign in to [Certificates, Identifiers & Profiles](https://developer.apple.com/account/resources/certificates/list) as the account holder.
2. Create a **Developer ID Application** certificate.
3. Download the certificate and export it from Keychain Access as a `.p12` file **with its private key** (right-click the certificate, Export, choose Personal Information Exchange `.p12`, set an export password).
4. Base64-encode the `.p12` and store it as the GitHub secret `APPSTORE_CERTIFICATES_FILE_BASE64`. The password chosen in the export dialog is stored as `APPSTORE_CERTIFICATES_PASSWORD`.

```bash
# On macOS, after exporting the .p12:
base64 -i DeveloperID.p12 | pbcopy
```

### 3. App Store Connect team API key

1. In [App Store Connect](https://appstoreconnect.apple.com/) open **Users and Access → Integrations → App Store Connect API**.
2. Create a **team** API key with the **Developer** role or higher.
3. Record the key's **Key ID** and the team's **Issuer ID**.
4. Download the `.p8` private key file — Apple lets you download it only once.
5. Store:
   - `APPSTORE_API_KEY_ID` — the Key ID.
   - `APPSTORE_ISSUER_ID` — the Issuer ID.
   - `APPSTORE_API_PRIVATE_KEY` — the full text of the `.p8` file, including its PEM header and footer lines.

### 4. Signing identity variable

Create the repository variable `MACOS_SIGNING_IDENTITY` holding the certificate's common name **exactly** as `security find-identity -v -p codesigning` prints it on a Mac that has the certificate and key installed:

```bash
security find-identity -v -p codesigning
```

The expected format of the identity string is:

```text
Developer ID Application: Example Inc (TEAMID)
```

Copy the quoted name after the SHA-1 hash, without the quotes.

### Summary of repository settings

| Name | Kind | Value |
|---|---|---|
| `APPSTORE_CERTIFICATES_FILE_BASE64` | secret | base64 of the Developer ID Application `.p12` (with private key) |
| `APPSTORE_CERTIFICATES_PASSWORD` | secret | password of that `.p12` export |
| `APPSTORE_API_KEY_ID` | secret | App Store Connect API key ID |
| `APPSTORE_ISSUER_ID` | secret | App Store Connect team issuer ID |
| `APPSTORE_API_PRIVATE_KEY` | secret | contents of the `.p8` private key |
| `MACOS_SIGNING_IDENTITY` | variable | certificate common name, e.g. `Developer ID Application: Example Inc (TEAMID)` |

These are the only five secrets and one variable the release needs. No sixth secret exists.

## What the release workflow does

In the macOS leg of `.github/workflows/release.yml`:

1. **Import the certificate.** Before packaging, `Apple-Actions/import-codesign-certs` imports the `.p12` from `APPSTORE_CERTIFICATES_FILE_BASE64` / `APPSTORE_CERTIFICATES_PASSWORD` into a temporary keychain. The action is pinned by commit SHA, like every other action in the workflow, so the supply chain rule is not relaxed.
2. **Run the packaging script.** The step runs `bash packaging/macos/package.sh "<tag>" dist` from the repository root with `MACOS_SIGNING_IDENTITY`, `APPSTORE_API_KEY_ID`, `APPSTORE_API_PRIVATE_KEY`, and `APPSTORE_ISSUER_ID` in its environment. The script, in turn:
   - builds and signs the universal app with `nsh package --target macos --arch universal --sign "<identity>"` (Hardened Runtime and a secure timestamp),
   - notarizes the app and staples its ticket,
   - builds the DMG from the stapled app and an `Applications` shortcut,
   - signs, notarizes, and staples the DMG,
   - verifies both artifacts with `stapler validate` and `spctl`,
   - writes `dist/riff-<tag>-macos-universal.dmg` only after every check passes.
3. **Upload.** The leg uploads everything in `dist/`, which is the single DMG.
4. **Publish.** The `release` job on `ubuntu-latest` checks that `riff-<tag>-macos-universal.dmg` is present and attaches it to the GitHub pre-release. The publish job never sees Apple credentials and never runs on macOS.

Nothing in this setup affects the Windows and Linux builds.

## Security notes

- **No keychain profile is stored.** `notarytool` receives `--key`, `--key-id`, and `--issuer` on every invocation, not a saved profile. The script writes the `.p8` text to a temporary file with owner-only permissions and removes it on exit.
- **Nothing is echoed.** Credentials reach the script only as environment variables; the workflow never enables shell tracing around them and never prints them.
- **Temporary keychain.** The import action creates a temporary keychain on the ephemeral runner; it does not survive the job.

## Rotating credentials

Rotate by replacing the GitHub secrets or the repository variable — no code change is needed. When the certificate is renewed, update `APPSTORE_CERTIFICATES_FILE_BASE64`, `APPSTORE_CERTIFICATES_PASSWORD`, and `MACOS_SIGNING_IDENTITY` together, since the identity string contains the certificate's common name.
