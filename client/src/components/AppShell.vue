<script setup>
import Sidebar from './Sidebar.vue'
import TopBar from './TopBar.vue'
defineProps({ route: String, compact: Boolean, profile: Object, wallet: Object, label: String })
defineEmits(['navigate', 'toggle', 'logout'])
</script>
<template>
  <div class="app-shell" :class="{ compact }">
    <Sidebar :route="route" :compact="compact" @navigate="$emit('navigate', $event)" @toggle="$emit('toggle')" />
    <main class="main-area">
      <TopBar :label="label" :profile="profile" :wallet="wallet" @logout="$emit('logout')" />
      <div class="main-scroll"><slot /></div>
    </main>
  </div>
</template>

<style>
.app-shell { height:100dvh; min-height:0; overflow:hidden; }
.app-shell > .sidebar { height:100%; min-height:0; flex-shrink:0; }
.app-shell > .sidebar > .brand,
.app-shell > .sidebar > .nav-label,
.app-shell > .sidebar > .sidebar-footer { flex-shrink:0; }
.app-shell > .sidebar > nav { min-height:0; overflow-y:auto; }
.app-shell > .main-area { display:flex; flex-direction:column; min-height:0; overflow:hidden; }
.app-shell .topbar { flex-shrink:0; }
.main-scroll { flex:1; min-height:0; overflow:auto; overscroll-behavior:contain; scrollbar-gutter:stable; }
.main-scroll > .builder-page { height:100%; min-height:0; }
.app-shell > .sidebar { transition: none; }
@media(min-width:701px) {
  .app-shell.compact .brand { padding:0; justify-content:center; }
  .app-shell.compact .brand-mark { display:none; }
  .app-shell.compact .menu-toggle { margin:0; width:36px; height:36px; }
}
@media(max-width:700px) {
  html body { min-width:0; }
  .app-shell > .sidebar { width:64px; padding:18px 8px; }
  .app-shell .sidebar .brand { padding:0; justify-content:center; }
  .app-shell .sidebar .brand > div:not(.brand-mark), .app-shell .sidebar .menu-toggle,
  .app-shell .sidebar .nav-label, .app-shell .sidebar .nav-item > span,
  .app-shell .sidebar .nav-arrow, .app-shell .sidebar-footer > span { display:none; }
  .app-shell .sidebar .nav-item, .app-shell .sidebar-footer { justify-content:center; }
  .app-shell .sidebar .nav-item { padding:12px 0; }
  .app-shell .topbar { height:64px; padding:12px; }
  .app-shell .top-actions { gap:10px; min-width:0; }
  .app-shell .profile > span { display:none; }
  .app-shell .content { padding:24px 16px; }
}
</style>
