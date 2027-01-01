import { fetchDelete, fetchPost, fetchPut } from '#api/fetch.ts';
import type { ActiveOtp } from '#api/types/authorize.ts';
import type { OtpCreatedResponse, OtpResponse } from '#api/types/otp.ts';
import type { I18n } from '../../i18n/common/interface';
import type {
    OtpActivateRequest,
    OtpActivateResponse,
    OtpCreateRequest,
    OtpCreateResponse,
    OtpDeleteRequest,
    OtpDeleteResponse,
    OtpKind,
} from '#mfa/otp/types.ts';

/** The name the user has set for this OTP, or a generic one for its kind. */
export function otpDisplayName(t: I18n, otp: ActiveOtp | OtpResponse): string {
    let [name, kind] = 'otp_id' in otp ? [otp.otp_name, otp.otp_kind] : [otp.name, otp.kind];
    if (name) {
        return name;
    }
    switch (kind) {
        case 'email':
            return t.mfa.otp.titleEmail;
        case 'time':
            return t.mfa.otp.titleTime;
        default:
            return kind;
    }
}

export async function postOtp(
    userId: string,
    kind: OtpKind,
    name: undefined | string,
    mfaModTokenId: string,
): Promise<OtpCreateResponse> {
    let payload: OtpCreateRequest = {
        otp_name: name?.trim() || undefined,
        otp_kind: kind,
        mfa_mod_token_id: mfaModTokenId,
    };
    let res = await fetchPost<OtpCreatedResponse>(`/auth/v1/users/${userId}/otp`, payload);
    if (res.error) {
        console.error(res.error);
        return {
            error: res.error.message || 'Error requesting an otp',
        };
    }
    if (!res.body) {
        let error = 'Did not receive a valid otp body';
        console.error(error);
        return { error };
    }

    return { data: res.body };
}

export async function putOtp(
    userId: string,
    id: string,
    code: string,
    mfaModTokenId: string,
): Promise<OtpActivateResponse> {
    let payload: OtpActivateRequest = {
        otp_id: id,
        otp_code: code,
        mfa_mod_token_id: mfaModTokenId,
    };
    let res = await fetchPut<null>(`/auth/v1/users/${userId}/otp`, payload);
    if (res.error) {
        console.error(res.error);
        return {
            error: res.error.message || 'Error activating the Otp',
        };
    }
    return {};
}

export async function deleteOtp(
    userId: string,
    id: string,
    mfaModTokenId?: string,
): Promise<OtpDeleteResponse> {
    let payload: OtpDeleteRequest = {
        otp_id: id,
        mfa_mod_token_id: mfaModTokenId,
    };
    let res = await fetchDelete<null>(`/auth/v1/users/${userId}/otp`, payload);
    if (res.error) {
        console.error(res.error);
        return {
            error: res.error.message || 'Error deleting otp',
        };
    }
    return {};
}
