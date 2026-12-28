export const EVENT_LEVELS = ['info', 'notice', 'warning', 'critical'] as const;
export type EventLevel = (typeof EVENT_LEVELS)[number];
export type EventType =
    | 'InvalidLogins'
    | 'IpBlacklisted'
    | 'IpBlacklistRemoved'
    | 'JwksRotated'
    | 'NewUserRegistered'
    | 'NewRauthyAdmin'
    | 'NewRauthyVersion'
    | 'PossibleBruteForce'
    | 'RauthyStarted'
    | 'RauthyHealthy'
    | 'RauthyUnhealthy'
    | 'SecretsMigrated'
    | 'UserEmailChange'
    | 'UserPasswordReset'
    | 'Test'
    | 'BackchannelLogoutFailed'
    | 'ScimTaskFailed'
    | 'ForcedLogout'
    | 'UserLoginRevoke'
    | 'LoginNewLocation'
    | 'SuspiciousApiScan'
    | 'TokenIssued'
    | 'ConsentRevoked'
    | 'LdapLogin'
    | 'ConsentGranted'
    | 'ClientSsfUpdate'
    | 'GroupCreated'
    | 'GroupUpdated'
    | 'GroupDeleted'
    | 'RoleCreated'
    | 'RoleUpdated'
    | 'RoleDeleted'
    | 'UserGroupsChanged'
    | 'UserRolesChanged'
    | 'UserDeleted';

export interface EventsRequest {
    /// Unix timestamp in seconds
    from: number;
    /// Unix timestamp in seconds
    until?: number;
    level: EventLevel;
    typ?: EventType;
}

export interface EventResponse {
    id: string;
    timestamp: number;
    level: EventLevel;
    typ: EventType;
    ip?: string;
    data?: number;
    text?: string;
}
