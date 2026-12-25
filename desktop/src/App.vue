<script setup lang="ts">
import { computed, nextTick, onMounted, reactive, ref, watch } from 'vue'
import { open } from '@tauri-apps/plugin-dialog'
import { api, errorOf, mb, type AppEvent, type BatchProgress, type CacheItem, type Device, type DownloadProgress, type ItemResult, type Package, type Release, type Settings, type SettingsInput, type Snapshot, type Summary, type ToolStatus } from './api'

type Phase = 'idle' | NonNullable<Snapshot['busy']>

const s = reactive({
  ready: false,
  page: 'main' as 'main' | 'settings',
  phase: 'idle' as Phase,
  version: '',
  settings: null as Settings | null,
  settingsError: null as string | null,
  storageError: null as string | null,
  logPath: null as string | null,
  devices: [] as Device[],
  chosenSerial: '',
  serial: null as string | null,
  items: [] as CacheItem[],
  generation: 0,
  selected: new Set<number>(),
  choices: {} as Record<number, number>,
  danmaku: {} as Record<number, boolean>,
  results: {} as Record<number, ItemResult>,
  progress: null as BatchProgress | null,
  summary: null as Summary | null,
  stage: '',
  notice: '',
  error: '',
  logs: [] as string[],
  showLogs: false,
  packages: [] as Package[],
  toolDialog: null as string[] | null,
  download: null as DownloadProgress | null,
  downloadError: '',
  recoverable: 0,
  tools: [] as ToolStatus[],
  updateResult: '',
  release: null as Release | null,
  updateError: '',
  checking: false,
})
const draft = reactive({ adb: '', ffmpeg: '', ffprobe: '', output: '', temp: '' })
const busy = computed(() => s.phase !== 'idle')
const scanning = computed(() => s.phase === 'connect' || s.phase === 'scan')
const blocked = computed(() => !!s.storageError || !!s.settingsError)
const theme = computed(() => s.settings?.Theme ?? 'dark')
watch(theme, t => { document.documentElement.dataset.theme = t }, { immediate: true })
const accent = computed(() => s.settings?.Accent ?? 'blue')
watch(accent, a => { document.documentElement.dataset.accent = a }, { immediate: true })
// Swatch colours match each preset's dark-mode button colour in style.css.
const accents = [['blue', '藍色', '#0078d4'], ['pink', 'B 站粉', '#c82b62'], ['green', '綠色', '#187a4c'], ['purple', '紫色', '#6e48e5'], ['orange', '橘色', '#bf420c'], ['teal', '青色', '#0f7c80']] as const

function variantOf(item: CacheItem): number | null {
  const v = s.choices[item.id] ?? item.autoVariant ?? null
  // During a scan a row can arrive with fewer versions than it will end up with.
  return v !== null && item.variants[v] ? v : null
}
function exportable(item: CacheItem) {
  const v = variantOf(item)
  return !item.issue && v !== null && !item.variants[v].issue
}
function reason(item: CacheItem) {
  if (item.issue) return item.issue
  if (variantOf(item) === null) return '請先選擇畫質版本'
  return ''
}
function sizeOf(item: CacheItem) {
  const v = variantOf(item)
  return v === null ? null : item.variants[v].videoSize + item.variants[v].audioSize
}
const exportableItems = computed(() => s.items.filter(exportable))
const selectedItems = computed(() => s.items.filter(i => s.selected.has(i.id) && exportable(i)))
const selectedBytes = computed(() => selectedItems.value.reduce((n, i) => n + (sizeOf(i) ?? 0), 0))
const selectedDanmaku = computed(() => selectedItems.value.filter(i => i.danmaku > 0 && s.danmaku[i.id]).length)
const allSelected = computed(() => exportableItems.value.length > 0 && exportableItems.value.every(i => s.selected.has(i.id)))
const danmakuItems = computed(() => s.items.filter(i => i.danmaku > 0))
const allDanmaku = computed(() => danmakuItems.value.length > 0 && danmakuItems.value.every(i => s.danmaku[i.id]))
const someDanmaku = computed(() => !allDanmaku.value && danmakuItems.value.some(i => s.danmaku[i.id]))
const retryable = computed(() => s.items.filter(i => exportable(i) && ['failed', 'partial', 'cancelled', 'notStarted'].includes(s.results[i.id]?.outcome)))
const canExport = computed(() => !busy.value && !blocked.value && !!s.serial && selectedItems.value.length > 0)

function toggleAll(on: boolean) {
  s.selected = new Set(on ? exportableItems.value.map(i => i.id) : [])
}
function toggleAllDanmaku(on: boolean) {
  for (const item of danmakuItems.value) s.danmaku[item.id] = on
}
function toggle(item: CacheItem, on: boolean) {
  const next = new Set(s.selected)
  if (on && exportable(item)) next.add(item.id)
  else next.delete(item.id)
  s.selected = next
}
function choose(item: CacheItem, value: string) {
  if (value === '') delete s.choices[item.id]
  else s.choices[item.id] = Number(value)
  if (!exportable(item)) toggle(item, false)
}

// A new list never carries selections or results from the previous device or scan.
function clearChoices() {
  s.selected = new Set()
  s.choices = {}
  s.danmaku = {}
  s.results = {}
  s.summary = null
}
function apply(snapshot: { devices: Device[]; serial: string | null; items: CacheItem[]; generation: number }) {
  if (snapshot.generation !== s.generation) clearChoices()
  s.devices = snapshot.devices
  s.serial = snapshot.serial
  s.items = snapshot.items
  s.generation = snapshot.generation
  if (!s.devices.some(d => d.serial === s.chosenSerial)) s.chosenSerial = s.serial ?? ''
}
async function refresh() {
  const snap = await api.snapshot()
  s.version = snap.version
  s.settings = snap.settings
  s.settingsError = snap.settingsError
  s.storageError = snap.storageError
  s.logPath = snap.logPath
  s.packages = snap.packages
  s.recoverable = snap.recoverableJobs
  apply(snap)
  loadDraft()
  return snap.busy
}
function loadDraft() {
  if (!s.settings) return
  Object.assign(draft, { adb: s.settings.Adb, ffmpeg: s.settings.Ffmpeg, ffprobe: s.settings.Ffprobe, output: s.settings.Output, temp: s.settings.Temp })
}

function fail(e: unknown) {
  const err = errorOf(e)
  s.error = err.cancelled ? '' : err.message
  if (err.cancelled) s.notice = '已取消。'
  if (err.missing.length) openTools(err.missing)
}

async function run(phase: Phase, task: () => Promise<void>) {
  if (busy.value) return
  s.phase = phase
  s.error = ''
  s.notice = ''
  s.stage = ''
  try {
    await task()
  } catch (e) {
    fail(e)
    if (phase === 'connect' || phase === 'scan' || phase === 'export') await refresh().catch(() => {})
  } finally {
    s.phase = 'idle'
    s.stage = ''
    s.progress = null
  }
}

const connect = () => run('connect', async () => {
  s.items = []
  // Without a visible choice the backend takes the attached phone, which may not be the previous one.
  const result = await api.connect(s.devices.length > 1 ? s.chosenSerial || null : null)
  apply(result)
  if (!result.serial) s.notice = `找到 ${result.devices.length} 部裝置，請選擇要讀取的手機後再按連線。`
  else s.notice = scanNotice(result.items)
})
const rescan = () => run('scan', async () => {
  s.items = []
  const result = await api.scan()
  apply(result)
  s.notice = scanNotice(result.items)
})
function scanNotice(items: CacheItem[]) {
  const bad = items.filter(i => i.issue).length
  return `掃描完成，找到 ${items.length} 個項目${bad ? `，其中 ${bad} 個無法匯出（列中顯示原因）` : ''}。`
}

async function startExport(items: CacheItem[]) {
  await run('export', async () => {
    s.summary = null
    for (const i of items) delete s.results[i.id]
    const summary = await api.export(s.generation, items.map(i => ({ id: i.id, variant: variantOf(i), danmaku: i.danmaku > 0 && !!s.danmaku[i.id] })))
    s.summary = summary
    s.notice = `已處理 ${summary.successful + summary.partial + summary.failed}/${summary.total}：${summary.successful} 完成，${summary.partial} 部分完成，${summary.failed} 失敗，${summary.cancelled} 取消，${summary.notStarted} 未開始。`
  })
}
// A folder that was typed but refused must not send the videos to the previous one.
const folderSaved = () => draft.output === s.settings?.Output
const exportSelected = async () => { if (folderSaved() || await saveOutput()) await startExport(selectedItems.value) }
const retry = async () => { if (folderSaved() || await saveOutput()) await startExport(retryable.value) }

// A reloaded page shows the operation the backend is still running; its end arrives as an event, not as a command result.
let joined = false
let idleSeen = false
async function join() {
  const running = await refresh()
  if (!running) return
  if (idleSeen) {
    // It ended after that snapshot was taken.
    await refresh()
    return
  }
  joined = true
  s.phase = running
  if (running === 'download') openTools([])
}
async function leave() {
  joined = false
  await refresh().catch(() => {})
  s.toolDialog = null
  s.phase = 'idle'
  s.stage = ''
  s.progress = null
}

function onEvent(e: AppEvent) {
  switch (e.type) {
    case 'log':
      s.logs.push(e.line)
      if (s.logs.length > 2000) s.logs.splice(0, s.logs.length - 2000)
      break
    case 'stage':
      s.stage = e.text
      break
    case 'item':
      // A row is re-sent when the other app's copy of the same video merges into it.
      if (scanning.value) {
        if (!s.items.length) clearChoices()
        const i = s.items.findIndex(x => x.id === e.item.id)
        if (i >= 0) s.items[i] = e.item
        else s.items.push(e.item)
      }
      break
    case 'progress':
      s.progress = e.progress
      break
    case 'result':
      s.results[e.result.id] = e.result
      break
    case 'download':
      s.download = e.progress
      break
    case 'idle':
      idleSeen = true
      if (joined) leave()
      break
  }
}

async function setTheme(light: boolean) {
  if (!s.settings) return
  try {
    s.settings = await api.saveSettings({ ...currentInput(), theme: light ? 'light' : 'dark' })
  } catch (e) {
    fail(e)
  }
}
function currentInput() {
  const t = s.settings!
  return { adb: t.Adb, ffmpeg: t.Ffmpeg, ffprobe: t.Ffprobe, output: t.Output, temp: t.Temp, theme: t.Theme, accent: t.Accent, checkUpdates: t.CheckUpdates, fullDecode: !!t.FullDecode }
}
async function setAccent(value: string) {
  if (!s.settings) return
  try {
    s.settings = await api.saveSettings({ ...currentInput(), accent: value })
  } catch (e) {
    fail(e)
  }
}
async function setCheckUpdates(on: boolean) {
  if (!s.settings) return
  try {
    s.settings = await api.saveSettings({ ...currentInput(), checkUpdates: on })
  } catch (e) {
    fail(e)
  }
}
async function setFullDecode(on: boolean) {
  if (!s.settings) return
  try {
    s.settings = await api.saveSettings({ ...currentInput(), fullDecode: on })
  } catch (e) {
    fail(e)
  }
}
async function checkUpdate() {
  s.checking = true
  try {
    const r = await api.checkUpdate()
    s.updateResult = r.newer ? `發現新版本 ${r.version}` : '已是最新版本'
    if (r.newer) {
      s.release = r
      s.updateError = ''
    }
  } catch (e) {
    s.updateResult = errorOf(e).message
  } finally {
    s.checking = false
  }
}
// Startup check: only a newer, not skipped release is shown; no update or an error stays silent.
async function startupCheck() {
  if (!s.settings?.CheckUpdates) return
  try {
    const r = await api.checkUpdate()
    if (r.newer && r.version !== s.settings.SkipVersion) s.release = r
  } catch {
    // Offline use must not be interrupted.
  }
}
// On success the backend starts the new version and closes this window.
async function installUpdate() {
  s.updateError = ''
  s.download = null
  await run('update', async () => {
    try {
      await api.installUpdate(s.release!.version)
    } catch (e) {
      const err = errorOf(e)
      s.updateError = err.cancelled ? '已取消更新，仍使用目前的版本。' : err.message
    }
  })
}
function closeRelease() {
  s.release = null
  s.updateError = ''
}
async function skipRelease() {
  const version = s.release!.version
  closeRelease()
  try {
    s.settings = await api.skipVersion(version)
  } catch (e) {
    fail(e)
  }
}
async function openUrl(kind: 'project' | 'releases') {
  try {
    await api.openUrl(kind)
  } catch (e) {
    fail(e)
  }
}
// The "already exported" hints belong to one output folder.
async function saveWithHints(input: SettingsInput) {
  const before = s.settings?.Output
  s.settings = await api.saveSettings(input)
  if (s.items.length && s.settings.Output !== before) updateHints()
}
// Not awaited by the save: the folder can be on a slow drive.
async function updateHints() {
  const generation = s.generation
  const hints = await api.updateExported().catch(() => null)
  if (hints && generation === s.generation && !scanning.value) s.items.forEach((item, i) => { item.exported = hints[i] ?? false })
}
async function saveDraft() {
  s.error = ''
  try {
    await saveWithHints({ ...currentInput(), ...draft })
    loadDraft()
    s.notice = '設定已儲存。'
    await checkTools()
  } catch (e) {
    fail(e)
  }
}
// True when the folder shown on the main page is the saved one, so an export may use it. One at a time:
// a click right after typing waits for the save that the field has just started, and then finds nothing left to do.
let saving = Promise.resolve(true)
const saveOutput = () => saving = saving.then(storeOutput)
async function storeOutput() {
  s.error = ''
  if (!s.settings || draft.output === s.settings.Output) return true
  try {
    await saveWithHints({ ...currentInput(), output: draft.output })
    draft.output = s.settings.Output
    return true
  } catch (e) {
    fail(e)
    return false
  }
}
// Takes over the saved tool paths; folders typed into the form but not saved yet stay.
function adoptTools(saved: Settings) {
  s.settings = saved
  Object.assign(draft, { adb: saved.Adb, ffmpeg: saved.Ffmpeg, ffprobe: saved.Ffprobe })
}
// The backend checks saved paths, so the ones shown in the form are saved first.
async function checkDraftTools() {
  s.error = ''
  try {
    adoptTools(await api.saveSettings({ ...currentInput(), adb: draft.adb, ffmpeg: draft.ffmpeg, ffprobe: draft.ffprobe }))
  } catch (e) {
    return fail(e)
  }
  await checkTools()
}
let toolCheck = 0
async function checkTools() {
  // An older check finishing late must not overwrite the result for newer settings.
  const current = ++toolCheck
  try {
    const tools = await api.checkTools()
    if (current === toolCheck) s.tools = tools
  } catch (e) {
    fail(e)
  }
}
async function resetSettings() {
  s.error = ''
  try {
    s.settings = await api.resetSettings()
    s.settingsError = null
    loadDraft()
    s.notice = '已備份損壞的設定檔並改用預設值。'
  } catch (e) {
    fail(e)
  }
}
async function browse(field: keyof typeof draft, folder: boolean, saveNow = false) {
  const picked = await open(folder ? { directory: true } : { filters: [{ name: '執行檔', extensions: ['exe'] }] })
  if (typeof picked === 'string') {
    draft[field] = picked
    if (field === 'ffmpeg' && !draft.ffprobe) draft.ffprobe = picked.replace(/ffmpeg\.exe$/i, 'ffprobe.exe')
    if (saveNow) await saveOutput()
  }
}

function openTools(missing: string[]) {
  s.toolDialog = missing.length ? missing : s.packages.map(p => p.name)
  s.downloadError = ''
  s.download = null
}
const dialogPackages = computed(() => s.packages.filter(p => s.toolDialog?.includes(p.name)))
async function download() {
  const names = s.toolDialog ?? []
  s.downloadError = ''
  await run('download', async () => {
    try {
      adoptTools(await api.downloadTools(names))
      s.toolDialog = null
      s.notice = '工具已下載、驗證並設定完成。'
      await checkTools()
    } catch (e) {
      const err = errorOf(e)
      s.downloadError = err.cancelled ? '已取消下載，尚未完成的工具未變更。' : err.message
      // Tools are enabled one by one: an earlier one may already be saved, and the next save must not undo it.
      const saved = await api.snapshot().then(snap => snap.settings, () => null)
      if (saved) {
        adoptTools(saved)
        await checkTools()
      }
    }
  })
}
function closeDialog() {
  if (s.phase === 'download') api.cancel()
  else s.toolDialog = null
}
function switchPage() {
  // The main page shows the folder exports go to, so edits that were not saved in the settings are dropped.
  if (s.page === 'settings') loadDraft()
  s.page = s.page === 'settings' ? 'main' : 'settings'
  checkTools()
}
function manualTools() {
  s.toolDialog = null
  s.page = 'settings'
}

const recover = () => run('recover', async () => {
  const [cleaned, kept] = await api.recoverJobs()
  s.recoverable = kept
  s.notice = `已清理 ${cleaned} 個殘留暫存${kept ? `；${kept} 個目前無法清理，已保留（詳見記錄）` : ''}。`
})

async function openFolder(kind: 'log' | 'output') {
  try {
    await api.openFolder(kind)
  } catch (e) {
    fail(e)
  }
}

const overall = computed(() => {
  const p = s.progress
  return p ? `正在匯出 · 第 ${p.index} / ${p.total} 部 · 已處理 ${p.completed} 部` : ''
})
function resultDetail(r: ItemResult) {
  return [r.path?.split(/[\\/]/).pop(), r.detail].filter(Boolean).map(t => ' · ' + t).join('')
}
const outcomeLabel: Record<string, string> = { success: '完成', partial: '部分完成', failed: '失敗', cancelled: '已取消', notStarted: '未開始' }

// An open dialog takes the keyboard and gives it back when it closes; the page behind it is inert.
const dialogOpen = computed(() => !!s.toolDialog || !!s.release)
let lastFocus: HTMLElement | null = null
let giveBack = false
function onFocus(e: FocusEvent) {
  giveBack = false
  lastFocus = e.target as HTMLElement
}
watch([dialogOpen, () => s.toolDialog, () => s.phase], async ([open]) => {
  await nextTick()
  if (open) {
    giveBack = true
    // Also after a phase change, which replaces the button that was pressed.
    const dialog = document.querySelector<HTMLElement>('.dialog')
    if (dialog && !dialog.contains(document.activeElement)) dialog.focus()
  } else if (giveBack && !busy.value) {
    // Not before the work has ended: until then the button that opened the dialog is disabled.
    giveBack = false
    lastFocus?.focus()
  }
})
function onKey(e: KeyboardEvent) {
  if (e.key === 'Escape' && s.toolDialog) closeDialog()
  else if (e.key === 'Escape' && s.release && s.phase !== 'update') closeRelease()
}

onMounted(async () => {
  await api.onEvent(onEvent)
  try {
    await join()
  } catch (e) {
    fail(e)
  }
  s.ready = true
  await nextTick()
  await api.ready()
  startupCheck()
})
</script>

<template>
  <div class="app" @keydown="onKey">
    <div class="shell" :inert="dialogOpen || undefined" @focusin="onFocus">
      <aside class="rail" aria-label="控制與導覽">
        <div class="rail-top">
          <div class="brand-bar">
            <span class="logo" aria-hidden="true">
              <svg viewBox="0 0 24 24"><rect x="3" y="5" width="18" height="14" rx="2.5" /><path d="M10 9.5l5 2.5-5 2.5z" fill="currentColor" stroke="none" /></svg>
            </span>
            <div class="brand-text">
              <h1 class="brand-title">Bili 快取匯出</h1>
              <span class="brand-sub">BiliCacheExporter</span>
            </div>
          </div>

          <template v-if="s.page === 'main'">
            <div class="rail-section">
              <div class="rail-label">裝置連線</div>
              <div class="device">
                <div class="device-head">
                  <span class="device-badge" aria-hidden="true">
                    <svg class="device-icon" viewBox="0 0 24 24"><rect x="6" y="2" width="12" height="20" rx="2" /><path d="M11 18h2" /></svg>
                  </span>
                  <div class="device-meta">
                    <div class="title">{{ s.serial ? (s.devices.find(d => d.serial === s.serial)?.detail.match(/model:(\S+)/)?.[1] ?? 'Android 裝置') : '連接 Android 裝置' }}</div>
                    <div class="device-status" :class="s.serial ? 'good' : 'muted'">
                      <span class="status-dot" :class="{ online: !!s.serial }" aria-hidden="true"></span>
                      <span>{{ s.serial ? '已連線 · USB' : '啟用 USB 偵錯並解鎖手機' }}</span>
                    </div>
                  </div>
                </div>
                <select v-if="s.devices.length > 1" v-model="s.chosenSerial" class="rail-select" aria-label="選擇裝置" :disabled="busy">
                  <option value="" disabled>選擇裝置…</option>
                  <option v-for="d in s.devices" :key="d.serial" :value="d.serial">{{ (d.detail.match(/model:(\S+)/)?.[1] ?? d.serial) + ' · ' + ({ device: '可用', unauthorized: '未授權', offline: '離線' }[d.state] ?? d.state) }}</option>
                </select>
                <button class="rail-btn primary-outline" :disabled="busy || blocked || (s.devices.length > 1 && !s.chosenSerial)" @click="connect">
                  <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M21 12a9 9 0 0 0-9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" /><path d="M3 3v5h5" /><path d="M3 12a9 9 0 0 0 9 9 9.75 9.75 0 0 0 6.74-2.74L21 16" /><path d="M16 16h5v5" /></svg>
                  {{ s.phase === 'connect' ? '連線中…' : s.serial ? '重新連線' : '連線' }}
                </button>
              </div>
            </div>

            <div class="rail-section output">
              <label class="path">
                <span class="rail-label">輸出資料夾</span>
                <span class="path-row">
                  <input v-model="draft.output" aria-label="輸出資料夾" :disabled="busy || blocked" spellcheck="false" @change="saveOutput" />
                  <button type="button" class="browse-btn" :disabled="busy || blocked" @click="browse('output', true, true)">瀏覽</button>
                </span>
              </label>
              <div class="rail-summary">
                <span>已選 {{ selectedItems.length }} 部<template v-if="selectedItems.length"> · {{ mb(selectedBytes) }}</template></span>
                <span v-if="selectedDanmaku" class="accent">彈幕 {{ selectedDanmaku }} 部</span>
              </div>
              <button class="primary rail-cta" :disabled="!canExport" @click="exportSelected">
                <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 3v12" /><path d="M7 10l5 5 5-5" /><path d="M5 21h14" /></svg>
                匯出所選{{ selectedItems.length ? `（${selectedItems.length}）` : '' }}
              </button>
            </div>
          </template>
        </div>

        <div class="rail-bottom">
          <div class="rail-nav">
            <button class="nav-btn" :aria-label="theme === 'dark' ? '切換淺色模式' : '切換深色模式'" :disabled="!s.settings || busy || blocked" @click="setTheme(theme === 'dark')">
              <svg v-if="theme === 'dark'" viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="4" /><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4" /></svg>
              <svg v-else viewBox="0 0 24 24" aria-hidden="true"><path d="M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8z" /></svg>
              <span>{{ theme === 'dark' ? '淺色模式' : '深色模式' }}</span>
            </button>
            <button class="nav-btn" :class="{ active: s.page === 'settings' }" :aria-pressed="s.page === 'settings'" @click="switchPage">
              <svg v-if="s.page === 'settings'" viewBox="0 0 24 24" aria-hidden="true"><path d="M19 12H5" /><path d="M12 19l-7-7 7-7" /></svg>
              <svg v-else viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="3" /><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z" /></svg>
              {{ s.page === 'settings' ? '返回影片' : '設定' }}
            </button>
          </div>
          <div class="footer">
            <span class="status-dot" :class="{ online: !!s.serial }" aria-hidden="true"></span>
            <span>{{ s.serial ? '裝置已連線' : '尚未連線' }} · {{ { idle: '待命', connect: '連線中', scan: '掃描中', export: '匯出中', download: '下載工具中', recover: '清理暫存中', update: '更新中' }[s.phase] }}</span>
          </div>
        </div>
      </aside>

      <main class="pane">
        <div v-if="s.storageError || s.settingsError || (s.recoverable && !busy) || s.error || s.notice" class="notices">
          <div v-if="s.storageError" class="notice error" role="alert">{{ s.storageError }}。請將整個程式資料夾移到可寫的位置後再開啟。</div>
          <div v-if="s.settingsError" class="notice error" role="alert">
            <span>{{ s.settingsError }}</span>
            <button @click="resetSettings">備份並重設</button>
          </div>
          <div v-if="s.recoverable && !busy" class="notice" role="status">
            <span>找到 {{ s.recoverable }} 個先前未完成作業的暫存資料。只會清理可確認屬於本程式且未使用中的暫存，不會刪除已匯出影片。</span>
            <span class="actions">
              <button @click="recover">清理</button>
              <button class="quiet" @click="s.recoverable = 0">稍後</button>
            </span>
          </div>
          <div v-if="s.error" class="notice error" role="alert">{{ s.error }}</div>
          <div v-else-if="s.notice" class="notice" role="status">{{ s.notice }}</div>
        </div>

        <section v-if="s.page === 'settings'" class="pane-scroll settings-view" aria-labelledby="settings-title">
          <div class="settings-inner">
            <div class="heading">
              <div>
                <h2 id="settings-title">設定</h2>
                <p class="muted">外觀、工具與匯出位置</p>
              </div>
            </div>

            <div class="settings-group">
              <h3 class="group-title">外觀</h3>
              <div class="group-card">
                <label class="setting setting-row">
                  <span>淺色模式</span>
                  <input class="switch" type="checkbox" :checked="theme === 'light'" :disabled="busy || blocked" @change="setTheme(($event.target as HTMLInputElement).checked)" />
                </label>
                <div class="setting setting-row">
                  <span id="accent-label">主色</span>
                  <span class="swatches" role="radiogroup" aria-labelledby="accent-label">
                    <button v-for="a in accents" :key="a[0]" class="swatch" role="radio" :aria-checked="accent === a[0]" :aria-label="a[1]" :title="a[1]" :style="{ background: a[2] }" :disabled="busy || blocked" @click="setAccent(a[0])"></button>
                  </span>
                </div>
              </div>
            </div>

            <form class="settings-group" @submit.prevent="saveDraft">
              <h3 class="group-title">必要工具與位置</h3>
              <div class="group-card">
                <label v-for="f in ([['adb', 'ADB（adb.exe）', false], ['ffmpeg', 'FFmpeg（ffmpeg.exe）', false], ['ffprobe', 'FFprobe（ffprobe.exe）', false], ['output', '輸出資料夾', true], ['temp', '暫存資料夾（留空：輸出資料夾下的 .bili-temp）', true]] as const)" :key="f[0]" class="path setting-row path-setting">
                  <span class="path-label-row">
                    <span class="path-name">{{ f[1] }}</span>
                    <small v-if="s.tools.find(t => t.kind.toLowerCase() === f[0])" :class="s.tools.find(t => t.kind.toLowerCase() === f[0])!.ok ? 'good' : 'warning'">
                      {{ s.tools.find(t => t.kind.toLowerCase() === f[0])!.message }}
                    </small>
                  </span>
                  <span class="path-row">
                    <input v-model="draft[f[0]]" :aria-label="f[1]" :disabled="busy || blocked" spellcheck="false" />
                    <button type="button" :disabled="busy || blocked" @click="browse(f[0], f[2])">瀏覽</button>
                  </span>
                </label>
                <div class="setting setting-row form-footer">
                  <small>工具只在你按下載時取得，不會在啟動時自動更新。工具的相對路徑以程式資料夾為準。沒有設定檔時，會先從程式資料夾、再從 PATH 自動帶入。</small>
                  <span class="actions">
                    <button type="button" :disabled="busy || blocked" @click="openTools([])">下載並設定工具</button>
                    <button type="button" :disabled="busy || blocked" @click="checkDraftTools">檢查工具</button>
                    <button type="submit" class="primary" :disabled="busy || blocked">儲存設定</button>
                  </span>
                </div>
              </div>
            </form>

            <div class="settings-group">
              <h3 class="group-title">匯出、連線與日誌</h3>
              <div class="group-card">
                <label class="setting setting-row">
                  <span>匯出後完整驗證影音
                    <span class="hint" tabindex="0" @click.prevent>?<span id="full-decode-tip" class="tip" role="tooltip">把匯出的 MP4 從頭到尾完整解碼一次，確認每個影音封包都讀得出來，可抓出傳輸中斷或快取本身損壞的檔案。代價是匯出明顯變慢，影片越長越久。關閉時仍會檢查串流格式與加密，只是不逐格解碼。</span></span>
                  </span>
                  <input class="switch" type="checkbox" aria-describedby="full-decode-tip" :checked="!!s.settings?.FullDecode" :disabled="busy || blocked" @change="setFullDecode(($event.target as HTMLInputElement).checked)" />
                </label>
                <div class="setting setting-row">
                  <div class="setting-desc">
                    <div>日誌</div>
                    <small>記錄存放在程式旁的 log 資料夾，不會自動上傳；裝置序號、網址參數與個人路徑會遮蔽。</small>
                  </div>
                  <button :disabled="!s.logPath" @click="openFolder('log')">開啟日誌資料夾</button>
                </div>
                <div class="setting setting-row">
                  <div class="setting-desc">
                    <div>連線方式</div>
                    <small>按「連線」才檢查手機，成功後自動掃描。重新掃描與匯出前會再次確認裝置。待機時不輪巡裝置。</small>
                  </div>
                </div>
              </div>
            </div>

            <div class="settings-group">
              <h3 class="group-title">更新</h3>
              <div class="group-card">
                <label class="setting setting-row">
                  <span>啟動時檢查更新</span>
                  <input class="switch" type="checkbox" :checked="s.settings?.CheckUpdates ?? true" :disabled="busy || blocked" @change="setCheckUpdates(($event.target as HTMLInputElement).checked)" />
                </label>
                <div class="setting setting-row">
                  <span>目前版本 {{ s.version.split('+')[0] }}<span v-if="s.updateResult" class="muted" role="status"> · {{ s.updateResult }}</span></span>
                  <span class="actions">
                    <button @click="openUrl('project')">GitHub 專案頁面</button>
                    <button :disabled="s.checking" @click="checkUpdate">{{ s.checking ? '檢查中…' : '立即檢查' }}</button>
                  </span>
                </div>
              </div>
            </div>
          </div>
        </section>

        <section v-else class="main-view" aria-label="影片匯出">
          <div class="pane-header">
            <div v-if="s.items.length" class="toolbar">
              <label><input type="checkbox" :checked="allSelected" :disabled="busy || !exportableItems.length" @change="toggleAll(($event.target as HTMLInputElement).checked)" />全選可匯出項目</label>
              <label><input type="checkbox" aria-label="全選彈幕" :checked="allDanmaku" :indeterminate="someDanmaku" :disabled="busy || !danmakuItems.length" @change="toggleAllDanmaku(($event.target as HTMLInputElement).checked)" />全選彈幕</label>
              <span class="muted toolbar-summary">{{ s.items.length }} 個項目 · 已選 {{ selectedItems.length }} 部<template v-if="selectedItems.length"> · {{ mb(selectedBytes) }}</template> · 已選 {{ selectedDanmaku }} 部影片的彈幕</span>
              <span class="spacer"></span>
              <button class="toolbar-btn" :disabled="busy || !s.serial" @click="rescan">
                <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M21 12a9 9 0 0 0-9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" /><path d="M3 3v5h5" /><path d="M3 12a9 9 0 0 0 9 9 9.75 9.75 0 0 0 6.74-2.74L21 16" /><path d="M16 16h5v5" /></svg>
                重新掃描
              </button>
            </div>
            <div v-else class="toolbar toolbar-empty">
              <span class="toolbar-title">快取影片佇列</span>
            </div>
          </div>

          <div v-if="s.phase === 'export'" class="progress-dock">
            <div class="progress-box" aria-live="polite">
              <div class="progress-caption">
                <span>{{ overall || s.stage || '準備匯出…' }}</span>
                <button class="quiet" @click="api.cancel()">取消</button>
              </div>
              <progress aria-label="整體進度（以項目數計）" :max="s.progress?.total ?? 1" :value="s.progress?.completed ?? 0"></progress>
              <small>{{ s.progress?.stage }}<template v-if="s.progress?.fraction != null"> · {{ Math.round(s.progress.fraction * 100) }}%</template></small>
              <progress v-if="s.progress?.fraction != null" aria-label="目前階段進度" max="1" :value="s.progress.fraction"></progress>
              <progress v-else aria-label="目前階段進行中（無法量測百分比）"></progress>
            </div>
          </div>
          <div v-else-if="s.summary" class="progress-dock">
            <div class="progress-box" aria-live="polite">
              <div class="progress-caption">
                <span :class="s.summary.successful === s.summary.total ? 'good' : 'warning'">
                  {{ s.summary.successful === s.summary.total ? `匯出完成 · ${s.summary.total} 部影片` : `匯出結束 · ${s.summary.successful} 完成、${s.summary.partial} 部分完成、${s.summary.failed} 失敗、${s.summary.cancelled + s.summary.notStarted} 取消／未開始` }}
                </span>
                <span class="actions">
                  <button class="quiet" @click="openFolder('output')">開啟輸出資料夾</button>
                  <button v-if="retryable.length" :disabled="busy || blocked || !s.serial" @click="retry">重試未完成項目（{{ retryable.length }}）</button>
                </span>
              </div>
            </div>
          </div>

          <div class="pane-scroll queue-scroll">

            <ul v-if="s.items.length" class="rows" aria-label="快取影片">
              <li v-for="item in s.items" :key="item.id" class="row" :class="{ selected: s.selected.has(item.id), invalid: !!item.issue }">
                <input type="checkbox" :aria-label="'選取 ' + item.title" :checked="s.selected.has(item.id)" :disabled="busy || !exportable(item)" @change="toggle(item, ($event.target as HTMLInputElement).checked)" />
                <img v-if="item.cover" class="thumb" :src="item.cover" alt="" />
                <span v-else class="thumb" aria-hidden="true">無封面</span>
                <div class="info">
                  <div class="row-head">
                    <div class="title">{{ item.title }}</div>
                    <span class="size">{{ item.issue ? '無法匯出' : sizeOf(item) === null ? '待選畫質' : mb(sizeOf(item)!) }}</span>
                  </div>
                  <div class="meta">
                    <select v-if="item.variants.length > 1 && !item.issue" :aria-label="'畫質：' + item.title" :value="s.choices[item.id] ?? item.autoVariant ?? ''" :disabled="busy" @change="choose(item, ($event.target as HTMLSelectElement).value)">
                      <option value="" disabled>選擇畫質（{{ item.variants.length }} 個版本）</option>
                      <option v-for="(v, i) in item.variants" :key="i" :value="i" :disabled="!!v.issue">{{ v.quality.split('（')[0] }} · {{ v.label }} · {{ mb(v.videoSize + v.audioSize) }}{{ v.issue ? ' · 不可用：' + v.issue : '' }}</option>
                    </select>
                    <span v-else>{{ item.quality || '畫質未知' }}</span>
                    <span v-if="reason(item)" class="warning"> · {{ reason(item) }}</span>
                    <span v-if="!item.hasCover && !item.issue" class="muted"> · 快取沒有封面</span>
                  </div>
                  <div v-if="item.exported" class="meta accent exported">輸出資料夾已有同名影片，可能匯出過</div>
                  <div v-if="s.results[item.id]" class="meta" :class="s.results[item.id].outcome === 'success' ? 'good' : 'warning'">{{ outcomeLabel[s.results[item.id].outcome] }}{{ resultDetail(s.results[item.id]) }}</div>
                  <div v-else-if="s.progress && s.progress.id === item.id" class="meta accent">{{ s.progress.stage }}</div>
                  <label v-if="item.danmaku > 0" class="danmaku-option"><input v-model="s.danmaku[item.id]" type="checkbox" :aria-label="'匯出彈幕：' + item.title" :disabled="busy" /> 匯出彈幕 <span class="muted">· {{ item.danmaku.toLocaleString() }} 則</span></label>
                  <details v-if="item.inventory.length || item.variants.length > 1">
                    <summary>快取詳情</summary>
                    <div class="inventory">
                      <div v-if="item.source">來源：{{ item.source }}</div>
                      <div v-for="(v, i) in item.variants" :key="'v' + i">{{ v.quality }} · {{ mb(v.videoSize + v.audioSize) }}{{ v.issue ? ' · 不可用：' + v.issue : '' }}</div>
                      <div v-for="f in item.inventory" :key="f.path">{{ f.path }} · {{ f.size === null ? '大小未知' : f.size.toLocaleString() + ' bytes' }}{{ f.error ? ' · ' + f.error : '' }}</div>
                    </div>
                  </details>
                </div>
              </li>
            </ul>
            <div v-else class="rows empty" aria-live="polite">
              <div class="empty-icon" aria-hidden="true">
                <svg viewBox="0 0 24 24"><rect x="3" y="5" width="18" height="14" rx="2" /><path d="M10 9.5l5 2.5-5 2.5z" fill="currentColor" stroke="none" /></svg>
              </div>
              <h3>{{ scanning ? (s.stage || '正在處理…') : s.serial ? '這部手機沒有 Bilibili 快取影片' : '準備好，把影片帶回電腦' }}</h3>
              <p class="muted">{{ scanning ? '正在檢查影片資訊與可匯出狀態' : s.serial ? '可在手機下載影片後按「重新掃描」。' : '連接手機並按下「連線」，成功後會自動掃描影片。' }}</p>
              <button v-if="scanning" @click="api.cancel()">取消</button>
              <button v-else-if="s.serial" :disabled="busy || blocked" @click="rescan">重新掃描</button>
            </div>
            <p v-if="s.items.length && scanning" class="scan-banner muted small" aria-live="polite">{{ s.stage }} 已找到 {{ s.items.length }} 個項目… <button class="quiet" @click="api.cancel()">取消</button></p>
          </div>
        </section>

        <div class="log-dock">
          <div class="log-bar">
            <span class="spacer"></span>
            <button class="toolbar-btn quiet" :aria-expanded="s.showLogs" @click="s.showLogs = !s.showLogs">
              <svg viewBox="0 0 24 24" aria-hidden="true"><polyline points="4 17 10 11 4 5" /><line x1="12" y1="19" x2="20" y2="19" /></svg>
              {{ s.showLogs ? '收合' : '查看' }}詳細記錄
            </button>
          </div>
          <pre v-if="s.showLogs" class="logs" tabindex="0" aria-label="詳細記錄">{{ s.logs.join('\n') || '尚無記錄' }}</pre>
        </div>
      </main>
    </div>

    <div v-if="s.toolDialog" class="scrim" @mousedown.self.prevent>
      <section class="dialog" role="dialog" tabindex="-1" aria-modal="true" aria-labelledby="tools-title">
        <h3 id="tools-title">{{ s.phase === 'download' ? '正在準備必要工具' : '下載並設定必要工具' }}</h3>
        <p class="muted">工具會下載到程式旁的 tools 資料夾，核對 SHA-256 與可執行性後才啟用。也可以改為指定已有的工具。</p>
        <div v-for="p in dialogPackages" :key="p.name" class="tools-row">
          <div>
            <div class="title">{{ p.title }} {{ p.version }}</div>
            <div class="meta">來源：{{ p.publisher }} · 下載 {{ mb(p.size) }}</div>
            <div class="meta">{{ p.license }}</div>
          </div>
        </div>
        <template v-if="s.download && s.phase === 'download'">
          <progress aria-label="工具下載進度" :max="s.download.total" :value="s.download.bytes"></progress>
          <small>{{ s.download.name }} · {{ s.download.stage }} · {{ mb(s.download.bytes) }} / {{ mb(s.download.total) }}</small>
        </template>
        <p v-if="s.downloadError" class="warning" role="alert">{{ s.downloadError }}</p>
        <div class="actions end">
          <button @click="closeDialog">{{ s.phase === 'download' ? '取消下載' : '稍後' }}</button>
          <button v-if="s.phase !== 'download'" @click="manualTools">指定已有工具</button>
          <button v-if="s.phase !== 'download'" class="primary" @click="download">{{ s.downloadError ? '重試下載' : '下載並設定' }}</button>
        </div>
      </section>
    </div>
    <div v-if="s.release && !s.toolDialog" class="scrim" @mousedown.self.prevent>
      <section class="dialog" role="dialog" tabindex="-1" aria-modal="true" aria-labelledby="release-title">
        <h3 id="release-title">有新版本 {{ s.release.version }}</h3>
        <pre class="notes" tabindex="0" aria-label="版本說明">{{ s.release.notes || '這個版本沒有附上說明。' }}</pre>
        <template v-if="s.phase === 'update'">
          <progress aria-label="更新下載進度" :max="s.download?.total || 1" :value="s.download?.bytes ?? 0"></progress>
          <small>{{ s.download?.stage ?? '準備中' }}<template v-if="s.download"> · {{ mb(s.download.bytes) }} / {{ mb(s.download.total) }}</template></small>
        </template>
        <p v-else-if="busy" class="warning">匯出完成後才能更新。</p>
        <p v-if="s.updateError" class="warning" role="alert">{{ s.updateError }}</p>
        <div v-if="s.phase === 'update'" class="actions end">
          <button @click="api.cancel()">取消更新</button>
        </div>
        <div v-else class="actions end">
          <button v-if="s.updateError" @click="openUrl('releases')">開啟 Release 頁面</button>
          <button @click="closeRelease">稍後</button>
          <button @click="skipRelease">略過此版本</button>
          <button class="primary" :disabled="busy" @click="installUpdate">{{ s.updateError ? '重試更新' : '更新' }}</button>
        </div>
      </section>
    </div>
  </div>
</template>
