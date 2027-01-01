import type { OtpKind } from '#mfa/otp/types.ts';

export interface OtpResponse {
    id: string;
    name?: string;
    /// Unix timestamp in seconds
    last_used: number;
    kind: OtpKind;
    is_active: boolean;
}

export interface OtpCreatedResponse extends OtpResponse {
    /// Only exists for the kind `time`
    totp?: TotpSetupResponse;
}

export interface TotpSetupResponse {
    /// base32 encoded
    secret: string;
    uri: string;
    qr_code_svg: string;
}
