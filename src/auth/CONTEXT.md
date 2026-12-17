# Auth

This context defines the language for credentials, credential sources, and persisted auth storage. This is part of Miso's single language: product-wide terms such as UI, Agent, Session, Turn, and Provider are defined once in the root `CONTEXT.md`.

## Language

**Auth**:
The boundary that resolves credentials for a Provider.
_Avoid_: Provider when the focus is credential sourcing or storage.

**Credential**:
The secret material used to authenticate a Provider request.
_Avoid_: Provider profile, account.

**Credential Source**:
The origin from which Miso obtains a Credential.
_Avoid_: Runtime credential as a separate concept.

**Environment Credential**:
A Credential supplied by environment variables.
_Avoid_: Stored credential.

**AuthStore**:
The local persisted store for credentials.
_Avoid_: Session Store, config file.

**AuthRecord**:
One persisted credential record in the AuthStore.
_Avoid_: Provider profile.

**OAuth Credential**:
A Credential source record built from OAuth access and refresh material.
_Avoid_: API key.

**API Key Credential**:
A Credential source record built from one API key secret.
_Avoid_: OAuth credential.

**Readiness**:
What a Provider Profile's credential status means for choosing it: ready, blocked by a missing Credential, or unchecked, which is only a guess and never refuses. `claude-agent` is always unchecked, since Claude Code holds its own login and the real lookup of `claude` happens when a call starts.
_Avoid_: Credential status when the decision to allow or refuse is meant.

**Auth Command**:
The CLI flow used to acquire, store or remove credentials for a Provider.
_Avoid_: Session resume, login in the generic product sense.

## Example Dialogue

Developer: "Where does OpenRouter auth come from?"

Domain expert: "From a `Credential Source`. It may come from an environment variable or from the `AuthStore`."

Developer: "Is the provider responsible for storing that key?"

Domain expert: "No. `Auth` resolves the `Credential`; the `Provider` uses it."

Developer: "What is written to disk?"

Domain expert: "An `AuthRecord` in the `AuthStore`, not a Session Log and not general config."
