import type { Language } from './i18n';
import type { JsonValue } from '#utils/jsonValue.ts';

export interface UserPictureConfig {
    upload_allowed: boolean;
    content_len_limit: number;
}

export interface NewUserRequest {
    /// Validation: `email`
    email: string;
    /// Validation: PATTERN_USER_NAME
    given_name?: string;
    /// Validation: PATTERN_USER_NAME
    family_name?: string;
    language: Language;
    /// Validation: PATTERN_GROUP
    groups?: string[];
    /// Validation: PATTERN_ROLE_SCOPE
    roles: string[];
    /// Unix timestamp in seconds
    user_expires?: number;
    /// Valid timezone string like e.g. `Europe/Berlin`
    tz?: string;
}

export interface PreferredUsernameRequest {
    /// Validation: `[user_values.preferred_username] -> regex_rust`
    preferred_username?: string;
    /// Can only be set with an active `rauthy_admin` session
    force_overwrite?: boolean;
}

export interface UserValuesRequest {
    // Validation: PATTERN_DATE_STR
    birthdate?: string | null;
    // Validation: PATTERN_PHONE / 32
    phone?: string | null;
    // Validation: PATTERN_STREET / 48
    street?: string | null;
    // Validation: PATTERN_ALNUM / 24
    zip?: string | null;
    // Validation: PATTERN_CITY / 48
    city?: string | null;
    // Validation: PATTERN_CITY / 48
    country?: string | null;
    /// Validation: Valid Timezone in the format of `Europe/Berlin`
    tz?: string | null;
}

export interface UpdateUserRequest {
    /// Validation: `email`
    email: string;
    /// Validation: PATTERN_USER_NAME
    given_name?: string;
    /// Validation: PATTERN_USER_NAME
    family_name?: string;
    language?: Language;
    /// Validation: Applies password policy - max 1024 characters
    password?: string;
    /// Validation: PATTERN_ROLE_SCOPE
    roles: string[];
    /// Validation: PATTERN_GROUP
    groups?: string[];
    enabled: boolean;
    email_verified: boolean;
    /// Unix timestamp in seconds
    user_expires?: number;
    user_values?: UserValuesRequest;
}

export interface UpdateUserSelfRequest {
    // Validation: email
    email?: string | null;
    // Validation: PATTERN_USER_NAME / 32
    given_name?: string | null;
    // Validation: PATTERN_USER_NAME / 32
    family_name?: string | null;
    language?: Language;
    password_current?: string | null;
    mfa_code?: string | null;
    password_new?: string | null;
    user_values?: UserValuesRequest;
}

export interface UserAttrValueRequest {
    /// Validation: PATTERN_ATTR
    key: string;
    value: JsonValue;
}

export interface UserAttrValuesUpdateRequest {
    values: UserAttrValueRequest[];
}

export interface UserConsentDeleteResponse {
    /// `false` if there was no consent to delete
    consent_deleted: boolean;
    refresh_tokens_deleted: number;
}

export interface UserConsentsDeleteResponse {
    consents_deleted: number;
    /// From all clients of the deleted consents together
    refresh_tokens_deleted: number;
}

export interface UserConsentResponse {
    client_id: string;
    client_name?: string;
    /// null for a consent without a resource
    resource?: string;
    scopes: string[];
    created: number;
    updated: number;
    user_agent?: string;
}

export type UserAccountTypeResponse =
    'new' | 'password' | 'passkey' | 'federated' | 'federated_passkey' | 'federated_password';

export interface UserResponseSimple {
    id: string;
    email: string;
    given_name?: string;
    family_name?: string;
    created_at: number;
    last_login?: number;
    picture_id?: string;
}

export interface UserFederationResponse {
    auth_provider_id: string;
    federation_uid: string;
    created_at: number;
}

export interface UserResponse {
    id: string;
    email: string;
    given_name?: string;
    family_name?: string;
    language: Language;
    roles: string[];
    groups?: string[];
    enabled: boolean;
    email_verified: boolean;
    password_expires?: number;
    created_at: number;
    last_login?: number;
    last_failed_login?: number;
    failed_login_attempts?: number;
    user_expires?: number;
    account_type: UserAccountTypeResponse;
    webauthn_user_id?: string;
    user_values: UserValuesResponse;
    federations: UserFederationResponse[];
    picture_id?: string;
}

export interface UserValuesResponse {
    birthdate?: string;
    phone?: string;
    street?: string;
    zip?: string;
    city?: string;
    country?: string;
    preferred_username?: string;
    tz?: string;
}
