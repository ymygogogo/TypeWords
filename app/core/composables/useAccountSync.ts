import { onMounted, onUnmounted, ref, watch, type InjectionKey } from 'vue'
import { del, get, set } from 'idb-keyval'
import { useRouter } from 'vue-router'
import type { BackupData } from '../types'
import { useBaseStore, useRuntimeStore, useSettingStore } from '../stores'
import { useExport } from '../hooks/export'
import { PRACTICE_WORD_CACHE, checkAndUpgradePracticeWordCache } from '../utils/cache'
import { checkAndUpgradeSaveDict, checkAndUpgradeSaveSetting } from '../utils'
import { AccountError, accountApi, authenticatePasskey } from '../utils/account-api'
import { useDataSyncPersistence } from './useDataSyncPersistence'

type User = { id: string; name: string }
type Remote = { revision: number; data: BackupData | null }
type Baseline = { userId: string; revision: number; hash: string; pending?: boolean }
const BASELINE = 'typewords-account-sync'
const CONFLICT = 'typewords-account-previous-local'
const DEVICE_SETTINGS = ['first', 'firstTime', 'mobileNavCollapsed', 'sideExpand', 'showUsageTips'] as const

async function fingerprint(data: BackupData | null) {
  const canonical = JSON.stringify(data, (_, value) => {
    if (!value || typeof value !== 'object' || Array.isArray(value)) return value
    return Object.fromEntries(Object.keys(value).sort().map(key => [key, value[key]]))
  })
  const bytes = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(canonical))
  return Array.from(new Uint8Array(bytes), byte => byte.toString(16).padStart(2, '0')).join('')
}

export const accountSyncKey: InjectionKey<ReturnType<typeof useAccountSync>> = Symbol('typewords-account-sync')

export function useAccountSync() {
  const enabled = Boolean(useRuntimeConfig().public.accountSync)
  const router = useRouter()
  const store = useBaseStore()
  const settings = useSettingStore()
  const runtime = useRuntimeStore()
  const persistence = useDataSyncPersistence()
  const { getExportedData } = useExport()
  const user = ref<User | null>(null)
  const wechatEnabled = ref(false)
  const passwordLogin = ref<boolean | null>(null)
  const busy = ref(false)
  const status = ref<'idle' | 'offline' | 'ready' | 'waiting' | 'syncing' | 'synced'>('idle')
  const error = ref('')
  const choice = ref<Remote | null>(null)
  const recovery = ref('')
  let baseline: Baseline | undefined
  let timer: ReturnType<typeof setTimeout> | undefined
  let rerun = false

  function message(reason: unknown) {
    if (reason instanceof AccountError) return reason.code
    if (reason instanceof DOMException && reason.name === 'NotAllowedError') return 'passkey_cancelled'
    if (reason instanceof Error && reason.message.startsWith('passkey_')) return reason.message
    return 'network_error'
  }

  async function capture() {
    const snapshot: BackupData = JSON.parse(JSON.stringify(await getExportedData()))
    for (const section of [snapshot.val.dict.val, snapshot.val.setting.val]) {
      delete section.load
      delete section._ignoreWatch
    }
    for (const key of DEVICE_SETTINGS) delete snapshot.val.setting.val[key]
    return { snapshot, hash: await fingerprint(snapshot) }
  }

  async function remember(revision: number, hash: string) {
    if (!user.value) return
    const next = { userId: user.value.id, revision, hash }
    await set(BASELINE, next)
    baseline = next
  }

  function inPractice() {
    return /^\/(practice-|words-test)/.test(router.currentRoute.value.path)
  }

  async function applyRemote(remote: Remote) {
    if (!remote.data) return
    const { val } = JSON.parse(JSON.stringify(remote.data)) as BackupData
    val.dict.val = await checkAndUpgradeSaveDict(val.dict)
    val.setting.val = await checkAndUpgradeSaveSetting(val.setting)
    for (const key of DEVICE_SETTINGS) val.setting.val[key] = settings[key]
    val[PRACTICE_WORD_CACHE.key] = checkAndUpgradePracticeWordCache(val[PRACTICE_WORD_CACHE.key], val.setting.val)
    runtime.globalLoading = true
    try {
      await persistence.restoreLocalData(val)
      settings.setState({ ...val.setting.val, load: true })
      store.setState({ ...val.dict.val, load: true })
      await remember(remote.revision, (await capture()).hash)
    } finally {
      runtime.globalLoading = false
    }
  }

  async function upload(local: Awaited<ReturnType<typeof capture>>, revision: number) {
    const remote = await accountApi<Remote>('/snapshot', { revision, data: local.snapshot }, 'PUT')
    if (!remote.data || await fingerprint(remote.data) !== local.hash) {
      choice.value = remote
      return
    }
    await remember(remote.revision, local.hash)
    choice.value = null
    status.value = 'synced'
  }

  async function sync(prefer?: 'local' | 'cloud') {
    if (!user.value || !store.load || !settings.load) return
    if (busy.value) {
      rerun = true
      return
    }
    if (runtime.globalLoading) {
      schedule()
      return
    }
    busy.value = true
    error.value = ''
    status.value = 'syncing'
    try {
      const local = await capture()
      const remote = await accountApi<Remote>('/snapshot')
      if (prefer && choice.value?.revision !== remote.revision) {
        choice.value = remote
        return
      }
      if ((!baseline || baseline.pending || (baseline.revision > 0 && !remote.data)) && !prefer) {
        choice.value = remote
        return
      }
      if (prefer === 'local') {
        await upload(local, remote.revision)
        return
      }
      if (prefer === 'cloud' || (remote.revision !== baseline?.revision && local.hash === baseline?.hash)) {
        if (inPractice()) {
          status.value = 'waiting'
          return
        }
        if ((await capture()).hash !== local.hash) {
          rerun = true
          return
        }
        if (prefer === 'cloud') await set(CONFLICT, { at: Date.now(), data: local.snapshot })
        await applyRemote(remote)
        choice.value = null
      } else if (local.hash !== baseline?.hash) {
        await upload(local, baseline!.revision)
        return
      }
      status.value = 'synced'
    } catch (reason) {
      if (reason instanceof AccountError && reason.status === 401) {
        user.value = null
        choice.value = null
      }
      error.value = message(reason)
      status.value = navigator.onLine ? 'ready' : 'offline'
    } finally {
      if (status.value === 'syncing') status.value = 'ready'
      busy.value = false
      if (rerun) {
        rerun = false
        schedule()
      }
    }
  }

  function schedule() {
    if (!user.value || !baseline || baseline.pending || choice.value) return
    clearTimeout(timer)
    timer = setTimeout(() => void sync(), 1000)
  }

  async function preserveCloudBeforeLocalChange(clear: boolean) {
    if (!enabled) return true
    if (busy.value) return false
    clearTimeout(timer)
    choice.value = null
    if (clear) {
      await del(BASELINE)
      await del(CONFLICT)
      baseline = undefined
    } else if (baseline) {
      baseline = { ...baseline, pending: true }
      await set(BASELINE, baseline)
    }
    return true
  }

  async function attach(account: User | null) {
    if (!account) {
      user.value = null
      return
    }
    const previous = await get<Baseline>(BASELINE)
    if (previous && previous.userId !== account.id) {
      await accountApi('/auth/logout', {})
      user.value = null
      throw new Error('passkey_profile_in_use')
    }
    baseline = previous
    user.value = account
    await sync()
  }

  async function refreshSession() {
    try {
      const session = await accountApi<{ user: User | null; wechatEnabled: boolean; passwordLogin: boolean }>('/session')
      wechatEnabled.value = session.wechatEnabled
      passwordLogin.value = Boolean(session.passwordLogin)
      await attach(session.user)
    } catch (reason) {
      error.value = message(reason)
    }
  }

  async function signIn(action: string, name: string, code: string, password: string) {
    error.value = ''
    try {
      const result = passwordLogin.value
        ? await accountApi<{ user: User; recoveryCode?: string }>('/auth/password', { action, name, code, password })
        : await authenticatePasskey(action, name, code)
      recovery.value = result.recoveryCode ?? ''
      await attach(result.user)
    } catch (reason) {
      error.value = message(reason)
    }
  }

  async function signOut() {
    if (busy.value) return
    try {
      await accountApi('/auth/logout', {})
      clearTimeout(timer)
      user.value = null
      choice.value = null
      recovery.value = ''
      status.value = 'idle'
    } catch (reason) {
      error.value = message(reason)
    }
  }

  function onVisible() {
    if (!document.hidden) {
      if (user.value && !choice.value) void sync()
      else if (!user.value) void refreshSession()
    }
  }

  if (enabled) {
    watch(() => settings.load && store.load, ready => { if (ready) void refreshSession() })
    watch(() => router.currentRoute.value.path, schedule)
    store.$subscribe(schedule)
    settings.$subscribe(schedule)
    onMounted(() => {
      document.addEventListener('visibilitychange', onVisible)
      window.addEventListener('online', onVisible)
      window.addEventListener('typewords:practice-saved', schedule)
    })
    onUnmounted(() => {
      clearTimeout(timer)
      document.removeEventListener('visibilitychange', onVisible)
      window.removeEventListener('online', onVisible)
      window.removeEventListener('typewords:practice-saved', schedule)
    })
  }

  return {
    enabled, user, wechatEnabled, passwordLogin, busy, status, error, choice, recovery, sync, signIn, signOut, preserveCloudBeforeLocalChange,
    previousLocal: () => get<{ at: number; data: BackupData }>(CONFLICT),
    deviceCode: () => accountApi<{ code: string }>('/auth/device', {}),
    wechatCode: () => accountApi<{ code: string }>('/auth/wechat/link-code', {}),
    async startWechat(linkCode?: string) {
      const { url } = await accountApi<{ url: string }>('/auth/wechat/start', { link_code: linkCode?.trim() || null })
      window.location.assign(url)
    },
  }
}
