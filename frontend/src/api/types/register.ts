import type { UserValuesRequest } from '#api/types/user.ts';

export interface NewUserRegistrationRequest {
    /// Validation: `email`
    email: string;
    // Only sent when `[user_registration].danger_reg_acc_init_immediate` is set
    password?: string;
    /// Validation: `[user_values.preferred_username] -> regex_rust`
    preferred_username?: string;
    /// Validation: PATTERN_USER_NAME
    given_name?: string;
    /// Validation: PATTERN_USER_NAME
    family_name?: string;
    user_values?: UserValuesRequest;
    /// Validation: PATTERN_URI
    pow: string;
    /// Optional client-side PoW solve duration in milliseconds.
    pow_solve_dur_ms?: number;
    /// Validation: PATTERN_URI
    redirect_uri?: string;
}
