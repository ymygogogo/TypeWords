<script setup lang="ts">
import { watch } from 'vue'
import { BaseButton, Dialog } from '@/base'
import { useExport } from '@/core/hooks/export'
import { IS_DEV } from '@/core/config/env.ts'
import { Toast } from '~/base'

const model = defineModel()

const { loading: backupLoading, exportData } = useExport()

let backupTriggered = $ref(false)

watch(model, visible => {
  if (!visible) backupTriggered = false
})

async function onBackup() {
  backupTriggered = true
  let disabled = localStorage.getItem('disable360')
  if (disabled) {
    return Toast.success('已跳过导出')
  }
  await exportData('已自动备份数据', 'TypeWords数据备份.zip')
}
</script>

<template>
  <Dialog v-model="model" title="数据备份">
    <div class="backup-body flex flex-col gap-3 p-4">
      <div>
        进行下一步操作前，请先点击<span class="text-red font-bold"> 数据备份 </span
        >按钮备份当前数据，避免误操作导致数据无法恢复
      </div>

      <div class="flex flex-wrap justify-end gap-2 mt-4">
        <BaseButton size="large" :loading="backupLoading" @click="onBackup">数据备份</BaseButton>
        <slot :disabled="!backupTriggered"></slot>
      </div>
    </div>
  </Dialog>
</template>

<style scoped>
.backup-body {
  box-sizing: border-box;
  width: min(25rem, calc(100vw - 2rem));
}
</style>
