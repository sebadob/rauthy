import type { JwkKeyPairAlg } from './oidc';
import type { JsonValue } from '#utils/jsonValue.ts';

export const AuthFlowDeviceCode = 'urn:ietf:params:oauth:grant-type:device_code';
export const AuthFlowTokenExchange = 'urn:ietf:params:oauth:grant-type:token-exchange';
export type AuthFlow =
    | 'authorization_code'
    | 'client_credentials'
    | 'password'
    | 'refresh_token'
    | 'urn:ietf:params:oauth:grant-type:device_code'
    | 'urn:ietf:params:oauth:grant-type:token-exchange';
export type CodeChallengeMethod = 'plain' | 'S256';

export interface NewClientRequest {
    /// Validation: PATTERN_CLIENT_ID
    id: string;
    /// Validation: PATTERN_CLIENT_NAME
    name?: string;
    confidential: boolean;
    /// Validation: PATTERN_CLIENT_REDIRECT_URI
    redirect_uris: string[];
    /// Validation: PATTERN_CLIENT_REDIRECT_URI
    post_logout_redirect_uris?: string[];
    /// `local` or an https URL. A `[[consent.sources]]` entry for the requested resource takes
    /// precedence, unset falls back to `local`.
    /// Validation: `local` or PATTERN_CONSENT_URL, at most 1024 bytes; the backend applies the
    /// `validate_consent_source_url` rules (https, no userinfo, no fragment, no `lang` query key)
    consent?: string;
}

export interface ScimClientRequestResponse {
    /// Validation: `[a-zA-Z0-9,.:/_-&?=~#!$'()*+%@]+$`
    bearer_token: string;
    /// Validation: Valid URI with a non-empty host part
    base_uri: string;
    sync_groups: boolean;
    /// Validation: `^[a-z0-9-_/,:*]{2,64}$`
    group_sync_prefix?: string;
}

export interface SsfStreamRequestResponse {
    /// Push endpoint URI. Required for push streams and cleared for poll streams
    push_uri: string;
    /// `true` for push mode, `false` for poll mode
    is_push: boolean;
    /// Bearer credential for push delivery. Cleared for poll streams, which use a client token
    credentials: string;
}

export interface UpdateClientRequest {
    /// Validation: PATTERN_CLIENT_NAME
    name?: string;
    confidential: boolean;
    /// Validation: PATTERN_CLIENT_REDIRECT_URI
    redirect_uris: string[];
    /// Validation: PATTERN_CLIENT_REDIRECT_URI
    post_logout_redirect_uris?: string[];
    /// Validation: PATTERN_ORIGIN
    allowed_origins?: string[];
    enabled: boolean;
    flows_enabled: AuthFlow[];
    access_token_alg: JwkKeyPairAlg;
    id_token_alg: JwkKeyPairAlg;
    /// Validation: `10 <= auth_code_lifetime <= 300`
    auth_code_lifetime: number;
    /// Validation: `10 <= access_token_lifetime <= 86400`
    access_token_lifetime: number;
    /// Validation: `PATTERN_ROLE_SCOPE
    scopes: string[];
    /// Validation: PATTERN_ROLE_SCOPE
    default_scopes: string[];
    /// Validation: `Vec<^(plain|S256)$>`
    challenges?: CodeChallengeMethod[];
    force_mfa: boolean;
    /// Validation: PATTERN_CLIENT_URI
    client_uri?: string;
    /// Validation: PATTERN_CONTACT
    contacts?: string[];
    /// Validation: PATTERN_URI
    backchannel_logout_uri?: string;
    /// Validation: PATTERN_GROUP
    restrict_group_prefix?: string;
    /// Validation: JSON object, max 1024 serialized characters
    claims?: JsonValue;
    claims_at_root?: boolean;
    /// RFC 8707 allow-list of resource indicators this client may request.
    /// Validation: PATTERN_URI
    allowed_resources?: string[];
    /// Audiences always added to this client's tokens, independent of any request.
    /// Validation: PATTERN_URI
    default_aud?: string[];
    /// `local` or an https URL. A `[[consent.sources]]` entry for the requested resource takes
    /// precedence, unset falls back to `local`.
    /// Validation: `local` or PATTERN_CONSENT_URL, at most 1024 bytes; the backend applies the
    /// `validate_consent_source_url` rules (https, no userinfo, no fragment, no `lang` query key)
    consent?: string;
    /// RFC 8693: an `actor_token` in a token exchange must have been issued to this client.
    actor_same_client?: boolean;
    scim?: ScimClientRequestResponse;
    ssf?: SsfStreamRequestResponse;
}

export interface ClientSecretRequest {
    /// Validation: Value between 1 and 24
    cache_current_hours?: number;
}

export interface ClientResponse {
    id: string;
    name?: string;
    enabled: boolean;
    confidential: boolean;
    redirect_uris: string[];
    post_logout_redirect_uris?: string[];
    allowed_origins?: string[];
    flows_enabled: string[];
    access_token_alg: JwkKeyPairAlg;
    id_token_alg: JwkKeyPairAlg;
    auth_code_lifetime: number;
    access_token_lifetime: number;
    scopes: string[];
    default_scopes: string[];
    challenges?: string[];
    force_mfa: boolean;
    client_uri?: string;
    contacts?: string[];
    backchannel_logout_uri?: string;
    restrict_group_prefix?: string;
    claims?: JsonValue;
    claims_at_root: boolean;
    allowed_resources?: string[];
    default_aud?: string[];
    consent?: string;
    actor_same_client: boolean;
    scim?: ScimClientRequestResponse;
    /// Whether SSF is enabled globally. Stream controls are read-only when false
    ssf_globally_enabled: boolean;
    ssf?: SsfStreamRequestResponse;
}

export interface DashboardClientResponse {
    id: string;
    name?: string | null;
    client_uri: string;
    logo_updated?: number;
    logo_updated_dark?: number;
}

export interface ClientSecretResponse {
    id: string;
    confidential: boolean;
    secret?: string;
}
