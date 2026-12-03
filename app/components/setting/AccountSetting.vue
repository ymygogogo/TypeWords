<script setup lang="ts">
import { computed, inject, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { useRoute } from 'vue-router'
import { accountSyncKey } from '@/core/composables/useAccountSync'

const account = inject(accountSyncKey)!
const { user, busy, status, error, choice, recovery, wechatEnabled, passwordLogin } = account
const { locale } = useI18n()
const route = useRoute()
const zh = computed(() => /^(zh|tw)/i.test(locale.value))
const tr = (cn: string, en: string) => zh.value ? cn : en

type Action = 'login' | 'invite' | 'device' | 'recovery'
const action = ref<Action>('login')
const name = ref('')
const code = ref('')
const password = ref('')
const working = ref(false)
const generated = ref('')
const generatedKind = ref<'device' | 'wechat'>('device')
const wechatLink = ref('')
const wechatBrowser = /MicroMessenger/i.test(navigator.userAgent)
const labels = computed(() => ({
  login: passwordLogin.value ? tr('账号密码登录', 'Sign in with a password') : tr('通行密钥登录', 'Sign in with a passkey'),
  invite: tr('使用邀请码', 'Register with an invite'),
  device: tr('绑定新设备', 'Add this device'),
  recovery: tr('使用恢复码', 'Use a recovery code'),
}))
const actionable = computed(() => ({
  invalid_account_name: tr('账号名需为 3–32 个英文字母、数字、下划线或连字符。', 'Use 3–32 letters, digits, underscores or hyphens.'),
  invalid_credentials: tr('账号、登录凭据或验证码无效。', 'Check your account, credentials, or code.'),
  invalid_password_length: tr('请使用 12–128 个字符的密码。', 'Use a password between 12 and 128 characters.'),
  try_again_later: tr('尝试次数过多，请稍后再试。', 'Too many attempts. Try again in a few minutes.'),
  already_exists: tr('账号名已被使用，或该通行密钥已经绑定。', 'The account name or passkey is already in use.'),
  challenge_expired: tr('本次验证已失效，请重试。', 'This verification expired. Try again.'),
  passkey_cancelled: tr('验证已取消，或设备上没有对应通行密钥。', 'Verification was cancelled or this device has no matching passkey.'),
  passkey_unavailable: tr('此浏览器环境无法使用通行密钥，请用 HTTPS 在 Chrome 或 Edge 中打开。', 'Use this HTTPS site in a browser that supports passkeys.'),
  passkey_profile_in_use: tr('这个浏览器档案已绑定其他账号。请换一个浏览器档案登录。', 'This browser profile belongs to another account. Use a separate browser profile.'),
  snapshot_too_large: tr('数据超过 8 MiB。请先导出备份。', 'This data exceeds 8 MiB. Export a backup first.'),
  invalid_snapshot: tr('这份学习数据格式无法同步，可以先导出备份。', 'This learning data could not be synced. Export a backup to keep it.'),
  sign_in_required: tr('登录已过期，请重新登录。', 'Your session expired. Sign in again.'),
  network_error: tr('暂时无法连接后台。本机的数据仍会保存。', 'The server is unavailable. Your browser still saves your data.'),
}))
const errorText = computed(() => error.value
  ? actionable.value[error.value] ?? tr('操作失败，请重试。', 'The request failed. Try again.')
  : '')
const statusText = computed(() => ({
  idle: '',
  offline: tr('离线，联网后会重试。', 'Offline. Sync retries when reconnected.'),
  ready: tr('已连接', 'Connected'),
  waiting: tr('结束当前练习后会下载云端进度。', 'Cloud progress will load after this practice.'),
  syncing: tr('正在同步…', 'Syncing…'),
  synced: tr('本次同步已完成', 'Sync complete'),
})[status.value])
const showPrevious = ref(false)
void account.previousLocal().then(data => { showPrevious.value = Boolean(data) }).catch(() => {})
async function run(operation: () => Promise<unknown>) {
  if (working.value) return
  working.value = true
  try {
    await operation()
    showPrevious.value = Boolean(await account.previousLocal())
  } catch {
    error.value = 'network_error'
  } finally {
    working.value = false
  }
}

function submit() {
  void run(async () => {
    const entered = password.value
    password.value = ''
    await account.signIn(action.value, name.value, code.value, entered)
    if (user.value) code.value = ''
  })
}

async function generate(kind: 'device' | 'wechat') {
  await run(async () => {
    generatedKind.value = kind
    generated.value = (await (kind === 'device' ? account.deviceCode() : account.wechatCode())).code
  })
}

async function downloadPrevious() {
  await run(async () => {
    const item = await account.previousLocal()
    if (!item) return
    const url = URL.createObjectURL(new Blob([JSON.stringify(item.data)], { type: 'application/json' }))
    const link = document.createElement('a')
    link.href = url
    link.download = 'TypeWords-before-cloud.json'
    link.click()
    setTimeout(() => URL.revokeObjectURL(url), 1000)
  })
}

async function logout() {
  generated.value = ''
  await run(() => account.signOut())
}
</script>

<template>
  <section class="account-settings">
    <h2>{{ tr('账号同步', 'Account sync') }}</h2>
    <p>{{ tr('同步个人词库、学习进度和设置。离线练习仍保存在此浏览器。', 'Sync your dictionaries, progress, and settings. Offline practice is saved in this browser.') }}</p>
    <p v-if="errorText" role="alert">{{ errorText }}</p>
    <p v-else-if="route.query.wechat === 'failed'" role="alert">
      {{ tr('微信授权失败，或这个微信尚未绑定 TypeWords 账号。', 'WeChat authorization failed or is not linked to an account.') }}
    </p>

    <form v-if="!user && passwordLogin !== null" class="account-fields" @submit.prevent="submit">
      <label for="tw-account-action">{{ tr('登录方式', 'Account access') }}</label>
      <select id="tw-account-action" v-model="action">
        <template v-for="(label, key) in labels" :key="key">
          <option v-if="key !== 'device' || !passwordLogin" :value="key">{{ label }}</option>
        </template>
      </select>
      <template v-if="action === 'login' || action === 'invite'">
        <label for="tw-account-name">{{ tr('账号名', 'Account name') }}</label>
        <input id="tw-account-name" v-model.trim="name" required autocomplete="username" autocapitalize="off" maxlength="32" />
      </template>
      <template v-if="action !== 'login'">
        <label for="tw-account-code">{{ tr('验证码', 'Code') }}</label>
        <input id="tw-account-code" v-model.trim="code" required autocomplete="off" autocapitalize="off" spellcheck="false" />
      </template>
      <template v-if="passwordLogin">
        <label for="tw-account-password">{{ action === 'login' ? tr('密码', 'Password') : tr('设置密码（12–128 个字符）', 'Choose a password (12–128 characters)') }}</label>
        <input id="tw-account-password" v-model="password" type="password" required :autocomplete="action === 'login' ? 'current-password' : 'new-password'" />
      </template>
      <div><button type="submit" :disabled="working">{{ labels[action] }}</button></div>
    </form>
    <form v-if="!user && wechatEnabled && wechatBrowser" class="account-fields" @submit.prevent="run(() => account.startWechat(wechatLink))">
      <label for="tw-wechat-code">{{ tr('微信绑定码（已有绑定可留空）', 'WeChat link code (leave blank if already linked)') }}</label>
      <input id="tw-wechat-code" v-model.trim="wechatLink" autocomplete="off" autocapitalize="off" spellcheck="false" />
      <div><button type="submit" :disabled="working">{{ tr('微信授权', 'Continue with WeChat') }}</button></div>
    </form>

    <template v-if="user">
      <p><strong>{{ user.name }}</strong> <span role="status">{{ statusText }}</span></p>
      <div v-if="recovery" class="account-fields">
        <label for="tw-recovery">{{ tr('保存这次生成的恢复码，之后不会再次显示。', 'Save this one-time recovery code. It will not be displayed again.') }}</label>
        <input id="tw-recovery" readonly :value="recovery" autocomplete="off" />
      </div>
      <div v-if="choice" class="account-fields">
        <strong>{{ choice.data ? tr('选择保留的数据', 'Choose which data to keep') : tr('是否上传此浏览器的数据？', 'Upload this browser’s data?') }}</strong>
        <p v-if="choice.data">{{ tr('选用云端前，本机数据会留一份 JSON 快照。自定义音频请通过 ZIP 备份。', 'Using cloud data saves a local JSON copy first. Use ZIP for custom audio.') }}</p>
        <div class="account-actions">
          <button type="button" :disabled="busy || working" @click="run(() => account.sync('local'))">
            {{ choice.data ? tr('上传本机数据并覆盖云端', 'Upload local data and replace cloud copy') : tr('上传本机数据', 'Upload local data') }}
          </button>
          <button v-if="choice.data" type="button" :disabled="busy || working" @click="run(() => account.sync('cloud'))">
            {{ tr('使用云端数据', 'Use cloud data') }}
          </button>
        </div>
      </div>
      <div class="account-actions">
        <button v-if="!choice" type="button" :disabled="busy || working" @click="run(() => account.sync())">{{ tr('立即同步', 'Sync now') }}</button>
        <button v-if="!passwordLogin" type="button" :disabled="working" @click="generate('device')">{{ tr('生成设备绑定码', 'Create device code') }}</button>
        <button v-if="wechatEnabled" type="button" :disabled="working" @click="generate('wechat')">{{ tr('生成微信绑定码', 'Create WeChat link code') }}</button>
        <button v-if="showPrevious" type="button" :disabled="working" @click="downloadPrevious">{{ tr('下载覆盖前的本机快照', 'Download previous local snapshot') }}</button>
        <button type="button" :disabled="busy || working" @click="logout">{{ tr('退出登录', 'Sign out') }}</button>
      </div>
      <div v-if="generated" class="account-fields">
        <label for="tw-generated">{{ generatedKind === 'device' ? tr('在新设备选「绑定新设备」后输入，10 分钟内有效。', 'Enter this code on the new device within 10 minutes.') : tr('在微信内打开此页并输入绑定码，10 分钟内有效。', 'Open this page in WeChat and enter the code within 10 minutes.') }}</label>
        <input id="tw-generated" readonly :value="generated" autocomplete="off" />
      </div>
    </template>
  </section>
</template>

<style scoped>
.account-settings { display: grid; gap: 1rem; max-width: 42rem; }
.account-settings h2 { font-size: 1.4rem; font-weight: bold; }
.account-settings p { margin: 0; overflow-wrap: anywhere; }
.account-fields { display: grid; gap: .5rem; max-width: 28rem; min-width: 0; }
.account-actions { display: flex; flex-wrap: wrap; gap: .5rem; }
.account-settings button, .account-settings input, .account-settings select {
  min-height: 44px;
  max-width: 100%;
  padding: .35rem .7rem;
  color: inherit;
  background: var(--color-second);
  border: 1px solid var(--color-line);
  border-radius: .35rem;
}
.account-settings button { cursor: pointer; text-align: left; }
.account-settings button:hover:not(:disabled) { background: var(--color-fourth); }
.account-settings button:disabled { opacity: .65; cursor: wait; }
.account-settings :is(button, input, select):focus-visible { outline: 2px solid var(--color-select-bg); outline-offset: 2px; }
.account-settings [role='alert'] { color: var(--color-main-text); font-weight: bold; }
</style>
