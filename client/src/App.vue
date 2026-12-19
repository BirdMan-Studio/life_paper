<script setup>
import { provide, computed, onBeforeUnmount, onMounted, ref } from 'vue'
import AppShell from './components/AppShell.vue'
import TutorialGuide from './components/TutorialGuide.vue'
import LoginView from './views/LoginView.vue'
import WorldView from './views/WorldView.vue'
import CreaturesView from './views/CreaturesView.vue'
import ModelsView from './views/ModelsView.vue'
import SettingsView from './views/SettingsView.vue'
import ApiDocsView from './views/ApiDocsView.vue'
import ModelDetailView from './views/ModelDetailView.vue'
import ModelBuilderView from './views/ModelBuilderView.vue'
import ToastMessage from './components/ToastMessage.vue'
import { useSession } from './stores/session'
import { useDataStore } from './stores/data'
import { useI18n } from './i18n'

const session = useSession()
const data = useDataStore()
const { t } = useI18n()
const route = ref('world')
const guide = ref(null)
const guideFinished = ref(false)
function syncGuide(state) {
  if (state?.worldId !== guide.value?.worldId) guideFinished.value = false
  guide.value = state
}
function guideNavigate(page) {
  if (page !== route.value && canLeaveEditor()) route.value = page
}
const editorGuard = { canLeave: null }
provide('editorGuard', editorGuard)
function canLeaveEditor() { return editorGuard.canLeave?.() ?? true }
const compact = ref(false)
const notice = ref('')
const noticeTone = ref('info')
const selectedModel = ref(null)
const currentLabel = computed(() => route.value === 'model-detail' ? selectedModel.value?.name || t('nav.models') : route.value === 'model-builder' ? t('models.builder') : t(`nav.${route.value}`))
const isReady = computed(() => session.authenticated.value)
const toastMessage = computed(() => session.error.value || notice.value || data.error.value)
const toastTone = computed(() => session.error.value || data.error.value ? 'error' : noticeTone.value)

async function enterApp() { await data.load() }
async function login(payload) { if (await session.login(payload)) await enterApp() }
async function register(payload) { if (await session.register(payload)) saveNotice(t('notice.registered')) }
async function logout() { await session.logout(); data.reset(); route.value = 'world' }
async function deleteAccount() { try { await session.deleteAccount(); data.reset(); saveNotice(t('notice.deletedAccount')); route.value = 'world' } catch (error) { saveNotice(error.message, 'error') } }
async function toggleWorld() { try { await data.setActiveWorldStatus() } catch (error) { saveNotice(error.message, 'error') } }
function saveNotice(message, tone = 'info') { notice.value = message; noticeTone.value = tone }
function closeToast() { if (session.error.value) session.clearError(); else if (notice.value) notice.value = ''; else data.clearError() }
function serverChanged() { session.clearLocalSession(); data.reset(); selectedModel.value = null; route.value = 'world'; saveNotice(t('notice.serverChanged')) }
function openModel(model) { selectedModel.value = model; route.value = 'model-detail' }
async function modelDeleted() { await data.load(); selectedModel.value = null; route.value = 'models'; saveNotice(t('notice.modelDeleted')) }
async function modelCreated() { await data.load(); route.value = 'models'; saveNotice(t('models.createdNotice')) }
async function unlockPack(id, paid) { try { await data.unlockPack(id, paid); saveNotice(t('notice.componentUnlocked')) } catch (error) { saveNotice(error.message, 'error') } }
function expireSession() { session.clearLocalSession(); data.reset(); selectedModel.value = null; route.value = 'world'; saveNotice(t('notice.sessionExpired'), 'error') }
onMounted(async () => {
  window.addEventListener('life-paper:unauthorized', expireSession)
  if (await session.restore()) await enterApp()
})
onBeforeUnmount(() => window.removeEventListener('life-paper:unauthorized', expireSession))
</script>

<template>
  <ToastMessage :message="toastMessage" :tone="toastTone" @close="closeToast" />
  <LoginView v-if="!isReady" :loading="session.loading.value" @login="login" @register="register" @server-changed="serverChanged" />
  <AppShell v-else :route="route" :compact="compact" :profile="session.profile.value" :wallet="data.wallet.value" :label="currentLabel" @navigate="canLeaveEditor() && (route = $event)" @toggle="compact = !compact" @logout="canLeaveEditor() && logout()">
    <TutorialGuide v-if="guide && !guideFinished" @finish="guideFinished = true" :key="guide.worldId" :state="guide" :route="route" @navigate="guideNavigate" />
    <WorldView v-if="route === 'world' || (guide && !guideFinished)" v-show="route === 'world'" @guide="syncGuide" :worlds="data.worlds.value" :tutorials="data.tutorials.value" :world-mode="data.worldMode.value" :world-ready="!!data.ground.value" :game-servers="data.gameServers.value" :active-world="data.activeWorld.value" :ground="data.ground.value" :wallet="data.wallet.value" :models="data.models.value" :loading="data.worldsLoading.value" :create-local-world="data.createLocal" :open-tutorial="data.openTutorial" @select-mode="data.selectWorldMode" @select-world="data.selectWorld" @close-world="data.closeWorld" @refresh-worlds="data.loadWorlds" @toggle-world="toggleWorld" @notify="saveNotice" />
    <CreaturesView :wallet="data.wallet.value" v-if="route === 'creatures'" :components="data.allComponents.value" :tree="data.techTree.value" :loading="data.loading.value" :unlock-action="unlockPack" />
    <ModelsView v-else-if="route === 'models'" :models="data.models.value" :components="data.unlockedComponents.value" :loading="data.loading.value" @open="openModel" @create="route = 'model-builder'" />
    <ModelBuilderView v-else-if="route === 'model-builder'" :components="data.unlockedComponents.value" @back="route = 'models'" @created="modelCreated" @notify="saveNotice" />
    <ModelDetailView v-else-if="route === 'model-detail' && selectedModel" :model="selectedModel" @back="route = 'models'" @deleted="modelDeleted" />
    <ApiDocsView v-else-if="route === 'docs'" />
    <SettingsView v-else-if="route === 'settings'" :profile="session.profile.value" @saved="saveNotice" @delete-account="deleteAccount" />
  </AppShell>
</template>
