export type JwkKeyPairAlg =
    | 'RS256'
    | 'RS384'
    | 'RS512'
    | 'EdDSA'
    | 'Ed25519'
    | 'ML-DSA-44'
    | 'ML-DSA-65'
    | 'ML-DSA-87';
export type JwkKeyPairType = 'RSA' | 'OKP' | 'AKP';

export interface JWKSPublicKeyCerts {
    kty: JwkKeyPairType;
    use: string;
    alg: JwkKeyPairAlg;
    // Ed25519
    crv?: string;
    kid?: string;
    // RSA
    n?: string;
    // RSA
    e?: string;
    // OCT
    x?: string;
    // AKP (RFC 9964) - `pub` is a reserved word in TS, the API field is `pub`
    pub?: string;
}

export interface JWKSCerts {
    keys: JWKSPublicKeyCerts[];
}
