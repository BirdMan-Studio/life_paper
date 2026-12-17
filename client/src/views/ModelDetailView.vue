<script setup>
import { inject, computed, onMounted, onUnmounted, reactive, ref, shallowRef } from 'vue'
import { FolderOpen, BookOpen, X, ArrowLeft, ChevronRight, Download, File, Folder, FolderPlus, MoreHorizontal, Pencil, RefreshCw, Save, Trash2, Upload } from 'lucide-vue-next'
import { localWorlds } from '../api/localWorlds'
import { listEntries, readTree, differences, restoreTree } from '../api/programTree'
import { modelApi } from '../api/http'
import { readProgramFile, programFileBlob } from '../api/programFile'
import { useI18n } from '../i18n'
import ActionDialog from '../components/ActionDialog.vue'
import ToastMessage from '../components/ToastMessage.vue'
import OrganismInspector from '../components/OrganismInspector.vue'
import CodeEditor from '../components/CodeEditor.vue'

const props = defineProps({ model: Object, programApi: Object, instanceMode: Boolean, worldId: String, worldMode: String })
const fileApi = props.programApi || modelApi
const emit = defineEmits(['back', 'deleted'])
const entries = ref([])
const path = ref('')
const selectedFile = ref(null)
const fileContent = ref('')
const originalFile = shallowRef(null)
const originalText = ref(null)
const editedAt = ref(null)
function editText(value) {
  if (value === fileContent.value) return
  fileContent.value = value
  editedAt.value = Date.now()
}
function displayTime(ms) {
  return ms ? new Date(ms).toLocaleString('zh-CN', { hour12: false, fractionalSecondDigits: 3, year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', second: '2-digit' }) : '时间未知'
}
const editable = computed(() => originalText.value !== null)
const loading = ref(false)
const fileLoading = ref(false)
let fileRequest = 0
let folderRequest = 0
const error = ref('')
const desktop = !!window.__TAURI_INTERNALS__?.invoke
async function openProgramFolder() {
  try {
    await localWorlds.openProgramFolder(props.worldMode, props.worldId, props.model.id)
  } catch (cause) {
    error.value = cause.message
  }
}
const notice = ref('')
const saving = ref(false)
const filePicker = ref(null)
const folderPicker = ref(null)
const dialog = reactive({ open: false, title: '', message: '', inputLabel: '', inputValue: '', confirmText: '', destructive: false, resolve: null })
const { t, locale } = useI18n()
const sortedEntries = computed(() => [...entries.value].sort((a, b) => a.kind === b.kind ? a.name.localeCompare(b.name) : a.kind === 'folder' ? -1 : 1))
const breadcrumbs = computed(() => path.value ? path.value.split('/').filter(Boolean) : [])
function askDialog(options) { return new Promise((resolve) => { Object.assign(dialog, { inputValue: '', inputLabel: '', message: '', destructive: false }, options, { open: true, resolve }) }) }
function cancelDialog() { dialog.open = false; dialog.resolve?.(null); dialog.resolve = null }
function confirmDialog() { const value = dialog.inputLabel ? dialog.inputValue : true; dialog.open = false; dialog.resolve?.(value); dialog.resolve = null }

async function loadFolder(nextPath = path.value, force = false) {
  if (!force && !canLeaveFile()) return false
  const request = ++folderRequest
  fileRequest += 1
  path.value = nextPath
  entries.value = []; selectedFile.value = null; fileContent.value = ''
  originalFile.value = null; originalText.value = null
  fileLoading.value = false
  loading.value = true; error.value = ''
  try {
    entries.value = listEntries(baseline, nextPath)
  }
  catch (cause) { if (request === folderRequest) error.value = cause.message }
  finally { if (request === folderRequest) loading.value = false }
  return request === folderRequest
}
async function openEntry(entry, force = false) {
  if (!force && !canLeaveFile()) return
  if (entry.kind === 'folder') return loadFolder(entry.path)
  const request = ++fileRequest
  selectedFile.value = null; fileContent.value = ''; error.value = ''; fileLoading.value = true
  originalFile.value = null; originalText.value = null
  try {
    const content = await readProgramFile(baseline.files.get(entry.path), entry.path)
    if (request === fileRequest) {
      selectedFile.value = entry; fileContent.value = content.text ?? ''
      originalFile.value = content.blob; originalText.value = content.text; editedAt.value = content.blob.lastModified
    }
  } catch (cause) { if (request === fileRequest) error.value = cause.message }
  finally { if (request === fileRequest) fileLoading.value = false }
}
function parentFolder() { const parts = path.value.split('/').filter(Boolean); parts.pop(); return loadFolder(parts.join('/')) }
function chooseUpload() { filePicker.value?.click() }
function chooseFolderUpload() { folderPicker.value?.click() }
const editorGuard = inject('editorGuard', null)
function canExit() {
  return !saving.value && !conflictDialog.value?.open && (!baseline || canLeaveFile())
}
function guardUnload(event) {
  if (!canExit()) {
    event.preventDefault()
    event.returnValue = true
  }
}
function canLeaveFile() {
  if (saving.value || fileLoading.value || !baseline) return false
  if (selectedFile.value && editable.value && fileContent.value !== originalText.value) {
    error.value = '当前文件有未保存的修改，请先保存或撤销修改。'
    return false
  }
  return true
}

async function mutate(change, message) {
  if (!canLeaveFile()) return
  saving.value = true
  error.value = ''
  try {
    const files = new Map(baseline.files)
    change(files)
    const next = await restoreTree(fileApi, props.model.id, baseline, { files })
    baseline = next
    entries.value = listEntries(next, path.value)
    const selected = selectedFile.value
    if (selected && next.files.get(selected.path) !== originalFile.value) {
      const replacement = entries.value.find(item => item.path === selected.path)
      if (replacement) await openEntry(replacement, true)
      else await loadFolder(path.value, true)
    }
    notice.value = message
  } catch (cause) { await handleFailure(cause) }
  finally { saving.value = false }
}
function childPath(name) {
  if (!name || /[\\/]/.test(name) || name === '.' || name === '..') throw new Error('文件名无效')
  return path.value ? path.value + '/' + name : name
}
async function uploadFile(event) {
  const file = event.target.files?.[0]
  event.target.value = ''
  if (file) await mutate(files => files.set(childPath(file.name), file), t('detail.uploaded', { path: file.name }))
}
async function uploadFolder(event) {
  const batch = Array.from(event.target.files || [])
  event.target.value = ''
  if (!batch.length) return
  await mutate(files => {
    for (const file of batch) {
      const names = (file.webkitRelativePath || file.name).replaceAll('\\', '/').split('/')
      let target = childPath(names.shift())
      for (const part of names) {
        if (files.get(target)) throw new Error('目录与现有文件重名：' + target)
        files.set(target, null)
        target += '/' + part
      }
      files.set(target, file)
    }
  }, t('detail.folderUploaded', { count: batch.length }))
}
async function createEntry(folder) {
  if (!canLeaveFile()) return
  const title = t(folder ? 'detail.folderName' : 'detail.fileName')
  const name = (await askDialog({ title, inputLabel: title, inputValue: '', confirmText: t('common.confirm') }))?.trim()
  if (!name) return
  await mutate(files => {
    const target = childPath(name)
    if (files.has(target)) throw new Error('同名文件或文件夹已存在')
    files.set(target, folder ? null : new Blob())
  }, t(folder ? 'detail.folderCreated' : 'detail.fileCreated', { path: name }))
}
function createFolder() { return createEntry(true) }
function createFile() { return createEntry(false) }
async function renameEntry(entry) {
  if (!canLeaveFile()) return
  const title = t('detail.renamePrompt')
  const name = (await askDialog({ title, inputLabel: title, inputValue: entry.name, confirmText: t('common.confirm') }))?.trim()
  if (!name || name === entry.name) return
  await mutate(files => {
    const target = childPath(name)
    if (files.has(target)) throw new Error('同名文件或文件夹已存在')
    for (const [key, blob] of [...files]) {
      if (key === entry.path || key.startsWith(entry.path + '/')) {
        files.delete(key)
        files.set(target + key.slice(entry.path.length), blob)
      }
    }
  }, t('detail.renamed', { name }))
}
async function deleteEntry(entry) {
  if (!canLeaveFile() || !await askDialog({ title: t('common.delete'), message: t('detail.entryDeleteConfirm', { name: entry.name }), confirmText: t('common.delete'), destructive: true })) return
  await mutate(files => {
    for (const key of files.keys()) if (key === entry.path || key.startsWith(entry.path + '/')) files.delete(key)
  }, t('detail.deleted', { name: entry.name }))
}
async function handleFailure(cause) {
  error.value = cause.message
  if (cause.status === 409) {
    try { await compare(await snapshot()) }
    catch (retry) { error.value = retry.message }
  }
}

async function deleteModel() { if (!canLeaveFile()) return; if (!await askDialog({ title: t('detail.deleteModel'), message: t('detail.deleteConfirm', { name: props.model.name }), confirmText: t('common.delete'), destructive: true })) return; try { await fileApi.remove(props.model.id); emit('deleted') } catch (cause) { error.value = cause.message } }
const conflictDialog = ref(null)
const conflict = shallowRef(null)
const localWorld = computed(() => props.instanceMode && ['singleplayer', 'tutorial'].includes(props.worldMode))
let baseline
let checking = false
async function snapshot() {
  return readTree(fileApi, props.model.id, conflict.value?.server ?? baseline)
}
function editorTree() {
  const files = new Map(baseline.files)
  let time = baseline.time
  if (selectedFile.value && editable.value && fileContent.value !== originalText.value) {
    files.set(selectedFile.value.path, new Blob([fileContent.value]))
    time = Math.max(time, editedAt.value || 0)
  }
  return { files, time }
}
async function compare(server) {
  const previous = baseline
  const request = fileRequest
  const text = fileContent.value
  const client = editorTree()
  const changes = await differences(server, client)
  if (previous !== baseline || request !== fileRequest || text !== fileContent.value || !conflictDialog.value) return true
  if (!changes.length) {
    baseline = server
    return false
  }
  conflict.value = { client, server, changes }
  error.value = ''
  if (!conflictDialog.value.open) conflictDialog.value.showModal()
  return true
}
async function checkChanges() {
  if (!baseline || checking || saving.value || loading.value || dialog.open || docsDialog.value?.open || conflictDialog.value?.open) return
  checking = true
  const previous = baseline
  try {
    const server = await snapshot()
    if (previous === baseline && !saving.value && !dialog.open && !docsDialog.value?.open) await compare(server)
  } catch (cause) { error.value = cause.message }
  finally { checking = false }
}
async function resolveConflict(useStored) {
  if (saving.value) return
  saving.value = true
  error.value = ''
  try {
    const choice = conflict.value
    let server = await snapshot()
    if ((await differences(server, choice.server)).length) {
      if (await compare(server)) return
    } else if (!useStored) {
      server = await restoreTree(fileApi, props.model.id, server, choice.client)
    }
    const selected = selectedFile.value?.path
    baseline = server
    await loadFolder(server.files.get(path.value) === null ? path.value : '', true)
    const entry = entries.value.find(item => item.path === selected && item.kind === 'file')
    if (entry) await openEntry(entry, true)
    conflictDialog.value.close()
    conflict.value = null
  } catch (cause) { error.value = cause.message }
  finally { saving.value = false }
}
async function saveFile() {
  if (!selectedFile.value || !editable.value || saving.value || conflictDialog.value?.open) return false
  const entry = selectedFile.value
  const content = fileContent.value
  const blob = programFileBlob(originalFile.value, content, originalText.value)
  const request = fileRequest
  saving.value = true; error.value = ''
  try {
    const server = await snapshot()
    if (request !== fileRequest) return false
    if (!baseline) throw new Error('AI 文件快照加载失败，请重新进入编辑器。')
    if (server.version !== baseline.version && await compare(server)) return false
    if (request !== fileRequest) return false
    const files = new Map(server.files)
    files.set(entry.path, blob)
    baseline = await restoreTree(fileApi, props.model.id, server, { files })
    entries.value = listEntries(baseline, path.value)
    if (request === fileRequest) { originalFile.value = blob; originalText.value = content }
    notice.value = t('detail.saved', { path: entry.path })
    return true
  } catch (cause) { await handleFailure(cause); return false }
  finally { saving.value = false }
}
function downloadFile() { if (!selectedFile.value) return; const blob = editable.value ? programFileBlob(originalFile.value, fileContent.value, originalText.value) : originalFile.value; const url = URL.createObjectURL(blob); const link = document.createElement('a'); link.href = url; link.download = selectedFile.value.name; link.click(); setTimeout(() => URL.revokeObjectURL(url), 1000) }
onMounted(async () => {
  if (editorGuard) editorGuard.canLeave = canExit
  window.addEventListener('beforeunload', guardUnload)
  try { baseline = await snapshot() }
  catch (cause) { error.value = cause.message; return }
  if (!conflictDialog.value) return
  window.addEventListener('focus', checkChanges)
  const current = await loadFolder('')
  if (current && props.instanceMode) {
    const entry = entries.value.find(item => item.path === 'main.py' && item.kind === 'file')
    if (entry) await openEntry(entry)
  }
})
onUnmounted(() => {
  if (editorGuard?.canLeave === canExit) editorGuard.canLeave = null
  window.removeEventListener('beforeunload', guardUnload)
  window.removeEventListener('focus', checkChanges)
  folderRequest += 1; fileRequest += 1
})
import ApiDocsView from './ApiDocsView.vue'
const docsDialog = ref(null)
const docsLoaded = ref(false)
function showDocs() {
  docsLoaded.value = true
  docsDialog.value.showModal()
}
</script>

<template>
  <section class="content model-detail" :inert="saving"><ToastMessage :message="error || notice" :tone="error ? 'error' : 'info'" @close="error = ''; notice = ''" /><div class="detail-toolbar"><button class="ghost-btn" @click="canExit() && emit('back')"><ArrowLeft :size="15" /> {{ instanceMode ? '返回世界' : t('detail.back') }}</button><div class="detail-actions"><button type="button" class="ghost-btn" aria-haspopup="dialog" @click="showDocs"><BookOpen :size="15" /> {{ t('nav.docs') }}</button><button class="ghost-btn" @click="chooseUpload"><Upload :size="15" /> {{ t('detail.uploadFile') }}</button><button class="ghost-btn" @click="chooseFolderUpload"><FolderPlus :size="15" /> {{ t('detail.uploadFolder') }}</button><button class="ghost-btn" @click="createFile"><File :size="15" /> {{ t('detail.newFile') }}</button><button class="ghost-btn" @click="createFolder"><FolderPlus :size="15" /> {{ t('detail.newFolder') }}</button><button v-if="!instanceMode" class="danger-btn" @click="deleteModel"><Trash2 :size="15" /> {{ t('detail.deleteModel') }}</button><input ref="filePicker" type="file" hidden @change="uploadFile" /><input ref="folderPicker" type="file" webkitdirectory directory multiple hidden @change="uploadFolder" /></div></div><OrganismInspector :organism="model"><template #heading><div class="detail-heading"><div><span class="eyebrow cyan-text">{{ instanceMode ? '实例 AI' : t('labels.detailEyebrow') }}</span><h2>{{ model.name }}</h2><p>{{ model.id }}<template v-if="instanceMode"> · main.py</template><template v-else> · {{ t('detail.updated', { count: Object.keys(model.composition?.components || {}).length, time: new Date(model.updated_at).toLocaleString(locale === 'zh_CN' ? 'zh-CN' : 'en-US') }) }}</template></p></div></div></template></OrganismInspector><div class="model-detail-grid"><div class="file-panel"><div class="folder-bar"><button class="icon-btn" :disabled="!path" @click="parentFolder"><ArrowLeft :size="16" /></button><button class="crumb" @click="loadFolder('')">{{ t('common.root') }}</button><button v-if="desktop && instanceMode && !path && ['singleplayer', 'tutorial'].includes(worldMode)" type="button" class="crumb open-program" title="打开当前生物的代码根目录" @click="openProgramFolder"><FolderOpen :size="15" />从资源管理器打开</button><template v-for="(crumb, index) in breadcrumbs" :key="crumb"><ChevronRight :size="13" /><button class="crumb" @click="loadFolder(breadcrumbs.slice(0, index + 1).join('/'))">{{ crumb }}</button></template><button class="icon-btn refresh" @click="checkChanges"><RefreshCw :size="15" /></button></div><div v-if="loading" class="panel-empty">{{ t('detail.loading') }}</div><div v-else-if="!sortedEntries.length" class="panel-empty">{{ t('detail.empty') }}</div><div v-else class="file-list"><div v-for="entry in sortedEntries" :key="entry.path" class="file-row" :class="{ selected: selectedFile?.path === entry.path }" @dblclick="openEntry(entry)"><button class="file-main" @click="openEntry(entry)"><Folder v-if="entry.kind === 'folder'" :size="17" class="folder-icon" /><File v-else :size="17" class="file-icon" /><span>{{ entry.name }}</span></button><small>{{ entry.kind === 'file' ? `${entry.size || 0} B` : t('detail.folder') }}</small><div class="file-actions"><button class="icon-btn" :title="t('common.rename')" :disabled="instanceMode && entry.path === 'main.py'" @click.stop="renameEntry(entry)"><Pencil :size="14" /></button><button class="icon-btn" :title="t('common.delete')" :disabled="instanceMode && entry.path === 'main.py'" @click.stop="deleteEntry(entry)"><Trash2 :size="14" /></button><MoreHorizontal :size="15" /></div></div></div></div><div class="code-panel"><div class="code-header"><span>{{ selectedFile?.path || t('detail.chooseFile') }}</span><div v-if="selectedFile" class="code-actions"><button class="icon-btn" :title="t('common.save')" v-if="editable" :disabled="saving" @click="saveFile()"><Save :size="15" /></button><button class="icon-btn" :title="t('detail.download')" @click="downloadFile"><Download :size="15" /></button></div></div><CodeEditor v-if="selectedFile && editable" :key="selectedFile.path" :model-value="fileContent" @update:model-value="editText" :filename="selectedFile.path" @save="saveFile()" /><div v-else-if="selectedFile" class="panel-empty">{{ locale === 'zh_CN' ? '二进制文件' : 'Binary file' }} · {{ originalFile.size }} B</div><div v-else class="panel-empty">{{ t('detail.editorHint') }}</div></div></div><ActionDialog v-if="dialog.open" v-model:input-value="dialog.inputValue" v-bind="dialog" :cancel-text="t('common.cancel')" @confirm="confirmDialog" @cancel="cancelDialog" /></section>
  <dialog ref="conflictDialog" class="editor-docs version-dialog" aria-labelledby="version-title" @cancel.prevent>
    <h3 id="version-title">「{{ model.name }}」的 AI 文件不一致</h3>
    <p class="dialog-message">服务端与客户端的 AI 文件夹有 {{ conflict?.changes.length }} 处差异。选择后将同步整个文件夹，只存在于另一版本的文件也会被删除。</p>
    <p>服务端（{{ localWorld ? '存档文件' : '云端' }}）最后修改：{{ displayTime(conflict?.server.time) }}</p>
    <p>客户端（游戏编辑器）最后修改：{{ displayTime(conflict?.client.time) }}</p>
    <ul class="tree-diff">
      <li v-for="item in conflict?.changes" :key="item.path">{{ item.reason }} · <code>{{ item.path }}</code></li>
    </ul>
    <p v-if="error" role="alert">{{ error }}</p>
    <div class="modal-actions">
      <button class="ghost-btn" :disabled="saving" @click="resolveConflict(true)">保留服务端版本</button>
      <button class="primary-btn" :disabled="saving" @click="resolveConflict(false)">保留客户端版本</button>
    </div>
  </dialog>
  <dialog ref="docsDialog" class="editor-docs" :aria-label="t('nav.docs')" @click.self="docsDialog.close()">
    <ApiDocsView v-if="docsLoaded">
      <button type="button" class="icon-btn" :aria-label="t('organismActions.close')" @click="docsDialog.close()"><X :size="19" /></button>
    </ApiDocsView>
  </dialog>
</template>

<style scoped>
.detail-toolbar,.detail-actions{flex-wrap:wrap;gap:10px}.detail-actions button{white-space:nowrap}
.model-detail-grid{grid-template-columns:minmax(220px,.8fr) minmax(0,1.2fr)}
@media(max-width:800px){.model-detail-grid{grid-template-columns:minmax(0,1fr)}}
.editor-docs { width: min(1080px, 94vw); max-height: 88vh; padding: 0; margin: auto; overflow: auto; overscroll-behavior: contain; background: #111c2a; color: inherit; border: 1px solid var(--line); border-radius: 12px; }
.editor-docs::backdrop { background: rgb(3 9 16 / 72%); }
.editor-docs :deep(.docs-heading) { position: sticky; top: 0; z-index: 1; background: #111c2a; padding-block: 10px; }
.open-program { display: inline-flex; align-items: center; gap: 4px; color: var(--cyan); font-size: 12px; }
.editor-docs.version-dialog { width: min(520px, 94vw); padding: 22px; overflow-wrap: anywhere; }
.version-dialog .modal-actions { flex-wrap: wrap; }
.tree-diff { max-height: 28vh; overflow: auto; font-size: 13px; line-height: 1.8; }
</style>
