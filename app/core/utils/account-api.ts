import { withAppBaseURL } from './base-url'

export class AccountError extends Error {
  constructor(readonly status: number, readonly code: string) {
    super(code)
  }
}

export async function accountApi<T>(path: string, body?: unknown, method = body === undefined ? 'GET' : 'POST') {
  const response = await fetch(withAppBaseURL('/api' + path), {
    method,
    credentials: 'same-origin',
    cache: 'no-store',
    signal: AbortSignal.timeout(15000),
    headers: body === undefined ? undefined : { 'Content-Type': 'application/json' },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  if (response.status === 204) return undefined as T
  if (response.status === 429) throw new AccountError(429, 'try_again_later')
  const data = await response.json()
  if (!response.ok && !(response.status === 409 && path === '/snapshot')) {
    throw new AccountError(response.status, data.error ?? 'request_failed')
  }
  return data as T
}

function decode(value: string) {
  return Uint8Array.from(atob(value.replace(/-/g, '+').replace(/_/g, '/')), char => char.charCodeAt(0))
}

function encode(value: ArrayBuffer) {
  return btoa(Array.from(new Uint8Array(value), byte => String.fromCharCode(byte)).join(''))
    .replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '')
}

export async function authenticatePasskey(action: string, name: string, code: string) {
  if (!window.PublicKeyCredential || !window.isSecureContext) throw new Error('passkey_unavailable')
  const { challenge, options } = await accountApi<{ challenge: string; options: { publicKey: any } }>(
    '/auth/start', { action, name, code }
  )
  const key = options.publicKey
  key.challenge = decode(key.challenge)
  for (const item of [...(key.allowCredentials ?? []), ...(key.excludeCredentials ?? [])]) {
    item.id = decode(item.id)
  }
  if (key.user) key.user.id = decode(key.user.id)
  const passkey = (action === 'login'
    ? await navigator.credentials.get({ publicKey: key })
    : await navigator.credentials.create({ publicKey: key })) as PublicKeyCredential | null
  if (!passkey) throw new Error('passkey_cancelled')
  const response = passkey.response
  const common = { clientDataJSON: encode(response.clientDataJSON) }
  const encoded = 'attestationObject' in response
    ? { ...common, attestationObject: encode((response as AuthenticatorAttestationResponse).attestationObject) }
    : {
        ...common,
        authenticatorData: encode((response as AuthenticatorAssertionResponse).authenticatorData),
        signature: encode((response as AuthenticatorAssertionResponse).signature),
        userHandle: (response as AuthenticatorAssertionResponse).userHandle
          ? encode((response as AuthenticatorAssertionResponse).userHandle!)
          : null,
      }
  return accountApi<{ user: { id: string; name: string }; recoveryCode?: string }>('/auth/finish', {
    challenge,
    credential: {
      id: passkey.id,
      rawId: encode(passkey.rawId),
      type: passkey.type,
      extensions: passkey.getClientExtensionResults(),
      response: encoded,
    },
  })
}
