import type { CodeChallengeMethod, LoginConsent } from '#api/types/authorize.ts';

export type AuthProviderType = 'apple' | 'auto' | 'custom' | 'github' | 'google' | 'oidc';

export type ClaimMappingTyp = 'role' | 'group';

export interface ClaimMapping {
    /// Validation: PATTERN_JSON_PATH
    claim_path: string;
    /// Validation: PATTERN_CLAIM_VALUE
    claim_value: string;
    typ: ClaimMappingTyp;
    /// Validation: PATTERN_CLAIM_TARGET_ROLE for `role`, PATTERN_CLAIM_TARGET_GROUP for `group`
    target: string;
}

/** The Sign in with Apple credentials of an `apple` provider. */
export interface ProviderAppleRequest {
    /// Validation: PATTERN_APPLE_ID
    team_id: string;
    /// Validation: PATTERN_APPLE_ID
    key_id: string;
    /**
     * The `.p8` key as PKCS#8 PEM, max 1024 bytes. Mandatory on create and when `key_id`
     * changes; omit it on an update to keep the stored key. It is never returned.
     */
    private_key?: string;
}

export interface ProviderAppleResponse {
    team_id: string;
    key_id: string;
}

export interface ProviderRedirectUrisResponse {
    callback: string;
    /** For a provider that answers with a `form_post`, like Apple: its "Return URL". */
    form_post: string;
}

export interface ProviderRequest {
    /// Validation: PATTERN_CLIENT_NAME
    name: string;
    typ: AuthProviderType;
    enabled: boolean;

    /// Validation: PATTERN_URI
    issuer: string;
    /// Validation: PATTERN_URI
    authorization_endpoint: string;
    /// Validation: PATTERN_URI
    token_endpoint: string;
    /// Validation: PATTERN_URI. Optional: an empty string is rejected, leave it out instead.
    userinfo_endpoint?: string | null;

    use_pkce: boolean;
    client_secret_basic: boolean;
    client_secret_post: boolean;
    auto_onboarding: boolean;
    auto_link: boolean;
    /** No login button on the login and registration pages; `idp_hint` still works. */
    hide_login: boolean;

    /// Validation: PATTERN_URI
    client_id: string;
    /// Validation: max 256
    client_secret?: string;
    /** Mandatory for the `apple` type, where it replaces the `client_secret`. */
    apple?: ProviderAppleRequest;
    /// Validation: PATTERN_SCOPE_SPACE
    scope: string;

    /// Validation: PATTERN_JSON_PATH
    admin_claim_path?: string;
    /// Validation: PATTERN_CLAIM_VALUE
    admin_claim_value?: string;
    /// Validation: PATTERN_JSON_PATH
    mfa_claim_path?: string;
    /// Validation: PATTERN_CLAIM_VALUE
    mfa_claim_value?: string;

    /// Max 32 rules per provider, validated by the backend at save.
    claim_mappings?: ClaimMapping[];
}

export interface ProviderCallbackRequest {
    /// Validation: PATTERN_ALNUM
    state: string;
    /// Validation: PATTERN_URI
    code: string;
    /// Validation: PATTERN_ALNUM
    xsrf_token: string;
    /// Validation: PATTERN_URI
    pkce_verifier: string;

    /// Validation: PATTERN_ALNUM
    iss_atproto?: string;
}

export interface ProviderLoginRequest {
    // values for the downstream client
    /// Validation: `email`
    email?: string;
    /// Validation: PATTERN_CLIENT_ID
    client_id: string;
    /// Validation: PATTERN_URI
    redirect_uri: string;
    /// Validation: PATTERN_ROLE_SCOPE
    scopes?: string[];
    /// Validation: PATTERN_URI
    state?: string;
    /// Validation: PATTERN_URI
    nonce?: string;
    /// Validation: PATTERN_CODE_CHALLENGE
    code_challenge?: string;
    code_challenge_method?: CodeChallengeMethod;
    /// Validation: PATTERN_RESOURCE — RFC 8707 resource indicator
    resource?: string;

    // values for the callback from upstream
    /// Validation: PATTERN_URI
    provider_id: string;
    /// Validation: PATTERN_URI
    pkce_challenge: string;

    pow: string;

    /// Validation: PATTERN_ATPROTO_ID
    handle?: string;
    fwda?: boolean;
    consent?: LoginConsent;
}

export interface ProviderLookupRequest {
    /// Validation: PATTERN_URI
    issuer?: string;
    /// Validation: PATTERN_URI
    metadata_url?: string;
}

export interface ProviderResponse {
    id: string;
    name: string;
    typ: AuthProviderType;
    enabled: boolean;
    issuer: string;
    authorization_endpoint: string;
    token_endpoint: string;
    userinfo_endpoint?: string | null;
    client_id: string;
    /** Never set for the `apple` type. */
    client_secret?: string;
    /** Only set for the `apple` type. */
    apple?: ProviderAppleResponse | null;
    scope: string;
    admin_claim_path?: string;
    admin_claim_value?: string;
    mfa_claim_path?: string;
    mfa_claim_value?: string;
    claim_mappings: ClaimMapping[];
    use_pkce: boolean;
    client_secret_basic: boolean;
    client_secret_post: boolean;
    auto_onboarding: boolean;
    auto_link: boolean;
    /** No login button on the login and registration pages; `idp_hint` still works. */
    hide_login: boolean;
}

export interface ProviderLinkedUserResponse {
    id: string;
    email: string;
}

export interface ProviderLookupResponse {
    issuer: string;
    authorization_endpoint: string;
    token_endpoint: string;
    userinfo_endpoint?: string | null;
    scope: string;
    use_pkce: boolean;
    client_secret_basic: boolean;
    client_secret_post: boolean;
}
