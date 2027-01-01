import type { OtpKind } from '#mfa/otp/types.ts';

export type CodeChallengeMethod = 'plain' | 'S256';
export type JwtTokenType = 'Bearer' | 'DPoP' | 'Id' | 'Refresh';

export interface LoginRequest {
    /// Validation: `email`
    email?: string;
    /// Validation: Applies password policy - max 1024 characters
    password?: string;
    pow: string;
    /// Optional client-side PoW solve duration in milliseconds.
    pow_solve_dur_ms?: number;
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
    /// Validation: `plain|S256`
    code_challenge_method?: CodeChallengeMethod;
    /// RFC 8707 resource indicator forwarded from the authorization request.
    /// Validation: PATTERN_URI
    resource?: string;
    /// Validation: max 64
    resident_key_token?: string;
    fwda?: boolean;
    consent?: LoginConsent;
}

/// The consent given on the login page for the content that was shown.
export interface LoginConsent {
    content_hash: string;
    accepted_scopes: string[];
}

export interface LoginRefreshRequest {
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
    /// RFC 8707 resource indicator forwarded from the authorization request.
    /// Validation: PATTERN_RESOURCE
    resource?: string;
    fwda?: boolean;
    consent?: LoginConsent;
}

export interface RequestResetRequest {
    /// Validation: `email`
    email: string;
    /// Validation: PATTERN_URI
    redirect_uri?: string;
    pow: string;
    /// Optional client-side PoW solve duration in milliseconds.
    pow_solve_dur_ms?: number;
}

// export interface TokenSet {
//     access_token: string,
//     token_type: JwtTokenType,
//     id_token?: string,
//     expires_in: number,
//     refresh_token?: string,
// }

export interface ActiveOtp {
    otp_id: string;
    otp_name?: string;
    otp_kind: OtpKind;
}

export interface OtpLoginResponse {
    code: string;
    active_otps: ActiveOtp[];
    user_id: string;
}

export interface WebauthnLoginResponse {
    code: string;
    user_id: string;
    exp: number;
}

/**
 * A login that needs MFA responds with a list of these, one per method the user may choose.
 * All entries share the same `code`. An `OtpLoginResponse` is the one with `active_otps`.
 */
export type LoginResponse = WebauthnLoginResponse | OtpLoginResponse;
