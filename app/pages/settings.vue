<script setup lang="ts">
import { providers, defaultModel, modelChoices, geminiTextModels, catalogUpdatedAt, isCliProvider } from '~/lib/llmModels'
import ConnectionBackup from '~/components/connection/ConnectionBackup.vue'
import { invoke } from '@tauri-apps/api/core'
import { toast } from 'vue-sonner'
import { Badge } from '~/components/ui/badge'
import { Button } from '~/components/ui/button'
import { Input } from '~/components/ui/input'
import { Label } from '~/components/ui/label'
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '~/components/ui/select'
import { Separator } from '~/components/ui/separator'
import type { DetectedCli, LlmConfig, UserSettings } from '~/types/database'

useHead({ title: 'Settings' })

// ponytail: anomalies flagged by the AI are listed in the Insights panel rather
// than highlighted inline on the result table — inline row matching would need
// the model to return stable row identifiers, out of scope for this change.

// User preferences (currently just the AI result-explanation row cap).
const userSettings = ref<UserSettings | null>(null)
const explainMaxRows = ref(50)
const isSavingPrefs = ref(false)

async function loadUserSettings() {
  try {
    const s = await invoke<UserSettings>('get_settings')
    userSettings.value = s
    explainMaxRows.value = s.explain_max_rows
  }
  catch (err) {
    console.error('Failed to load user settings:', err)
  }
}

async function savePreferences() {
  isSavingPrefs.value = true
  try {
    // Clamp client-side too; the backend clamps to 1..1000 regardless.
    const rows = Math.min(1000, Math.max(1, Math.round(explainMaxRows.value || 50)))
    explainMaxRows.value = rows
    userSettings.value = await invoke<UserSettings>('update_settings', {
      settings: { explain_max_rows: rows },
    })
    toast.success('Preferences saved')
  }
  catch (err) {
    toast.error('Failed to save preferences', { description: err as string })
  }
  finally {
    isSavingPrefs.value = false
  }
}

const llmConfig = ref<LlmConfig>({
  provider: 'gemini',
  model: defaultModel('gemini'),
  api_key: '',
  api_url: null,
  created_at: '',
  updated_at: '',
})

const clearApiKey = ref(false)
const savedProvider = ref('')
const keepsApiKey = computed(() => !!llmConfig.value.has_api_key && savedProvider.value === llmConfig.value.provider && !clearApiKey.value)
const isSaving = ref(false)

// Local CLI detection & mode selection
const aiMode = ref<'cli' | 'api'>('cli')
const detectedClis = ref<DetectedCli[]>([])
const isDetectingClis = ref(false)
const isTestingCli = ref(false)

const installedCliCount = computed(() => detectedClis.value.filter(c => c.installed).length)
const selectedDetectedCli = computed(() => detectedClis.value.find(c => c.id === llmConfig.value.provider) ?? null)

async function scanInstalledClis(showToast = false) {
  isDetectingClis.value = true
  try {
    detectedClis.value = await invoke<DetectedCli[]>('detect_installed_clis')
    if (showToast) {
      const count = detectedClis.value.filter(c => c.installed).length
      toast.success(count > 0 ? `Detected ${count} installed AI CLI${count === 1 ? '' : 's'}` : 'No supported AI CLIs found on PATH')
    }
  }
  catch (err) {
    console.error('Failed to detect AI CLIs:', err)
    if (showToast) {
      toast.error('Could not scan for CLIs', { description: String(err) })
    }
  }
  finally {
    isDetectingClis.value = false
  }
}

function switchAiMode(mode: 'cli' | 'api') {
  if (aiMode.value === mode) return
  aiMode.value = mode
  if (mode === 'cli') {
    if (!isCliProvider(llmConfig.value.provider)) {
      const firstInstalled = detectedClis.value.find(c => c.installed)
      llmConfig.value.provider = firstInstalled?.id ?? 'cli_agy'
    }
  }
  else {
    if (isCliProvider(llmConfig.value.provider)) {
      llmConfig.value.provider = 'gemini'
    }
  }
}

function selectCliProvider(id: string) {
  llmConfig.value.provider = id
}

async function testSelectedCli() {
  if (!isCliProvider(llmConfig.value.provider)) return
  isTestingCli.value = true
  try {
    const reply = await invoke<string>('test_cli_provider', {
      provider: llmConfig.value.provider,
      model: llmConfig.value.model,
      binaryPath: llmConfig.value.api_url || null,
    })
    toast.success('CLI connection works', {
      description: reply.length > 100 ? `${reply.slice(0, 100)}…` : reply,
    })
  }
  catch (err) {
    toast.error('CLI test failed', { description: String(err) })
  }
  finally {
    isTestingCli.value = false
  }
}

let ollamaRequest = 0
let geminiRequest = 0
onBeforeUnmount(() => { ++ollamaRequest; ++geminiRequest })
const ollamaModels = ref<string[]>([])
const isFetchingOllamaModels = ref(false)

// Gemini models fetched live from the ListModels API. The hardcoded list above
// is the offline fallback; once fetched, these take precedence.
const geminiModels = ref<string[]>([])
const isFetchingGeminiModels = ref(false)

const currentProvider = computed(() =>
  providers.find(p => p.id === llmConfig.value.provider),
)

const availableModels = computed(() => {
  let suggestions = currentProvider.value?.models ?? []
  if (llmConfig.value.provider === 'ollama' && ollamaModels.value.length > 0) {
    suggestions = ollamaModels.value
  }
  if (llmConfig.value.provider === 'gemini' && geminiModels.value.length > 0) {
    suggestions = geminiModels.value
  }
  return modelChoices(suggestions, llmConfig.value.model)
})

const showApiUrl = computed(() =>
  llmConfig.value.provider === 'ollama' || llmConfig.value.provider === 'custom',
)

async function fetchOllamaModels() {
  const request = ++ollamaRequest
  const baseUrl = llmConfig.value.api_url || 'http://localhost:11434'
  const provider = llmConfig.value.provider
  isFetchingOllamaModels.value = true

  try {
    const models = await invoke<string[]>('list_ollama_models', { apiUrl: baseUrl })
    if (request !== ollamaRequest || llmConfig.value.provider !== provider || (llmConfig.value.api_url || 'http://localhost:11434') !== baseUrl) return
    ollamaModels.value = models
    toast.success(`Found ${models.length} local models`)
  }
  catch (err) {
    if (request !== ollamaRequest || llmConfig.value.provider !== provider || (llmConfig.value.api_url || 'http://localhost:11434') !== baseUrl) return
    ollamaModels.value = []
    toast.error('Could not fetch Ollama models', { description: String(err) })
  }
  finally {
    if (request === ollamaRequest) isFetchingOllamaModels.value = false
  }
}

// Saved keys are resolved in Rust. Only a newly typed key crosses into Rust.
async function fetchGeminiModels() {
  if (!llmConfig.value.api_key.trim() && !keepsApiKey.value) {
    toast.error('Enter your Gemini API key first')
    return
  }
  const apiKey = llmConfig.value.api_key.trim()
  const keepSavedKey = keepsApiKey.value
  const request = ++geminiRequest
  isFetchingGeminiModels.value = true
  try {
    const models = geminiTextModels(await invoke<string[]>('list_gemini_models', { apiKey: apiKey || null }))
    if (request !== geminiRequest || llmConfig.value.provider !== 'gemini' || llmConfig.value.api_key.trim() !== apiKey || keepsApiKey.value !== keepSavedKey) return
    geminiModels.value = models
    if (models.length === 0) {
      toast.error('No Gemini models support generateContent for this key')
      return
    }
    toast.success(`Found ${models.length} Gemini models`)
  }
  catch (err) {
    if (request !== geminiRequest || llmConfig.value.provider !== 'gemini' || llmConfig.value.api_key.trim() !== apiKey || keepsApiKey.value !== keepSavedKey) return
    geminiModels.value = []
    toast.error('Could not fetch Gemini models', {
      description: err instanceof Error ? err.message : String(err),
    })
  }
  finally {
    if (request === geminiRequest) isFetchingGeminiModels.value = false
  }
}

watch(() => llmConfig.value.api_url, () => {
  ++ollamaRequest; ollamaModels.value = []; isFetchingOllamaModels.value = false
}, { flush: 'sync' })
const loadingConfig = ref(true)
onMounted(async () => {
  try {
    const [config] = await Promise.all([
      invoke<LlmConfig>('get_llm_config'),
      scanInstalledClis(false),
    ])
    llmConfig.value = config
    aiMode.value = isCliProvider(config.provider) ? 'cli' : 'api'
    await nextTick()
    loadingConfig.value = false
    savedProvider.value = llmConfig.value.provider
    if (llmConfig.value.provider === 'ollama') {
      fetchOllamaModels()
    }
    else if (llmConfig.value.provider === 'gemini' && keepsApiKey.value) {
      fetchGeminiModels()
    }
  }
  catch (err) {
    console.error('Failed to load LLM config:', err)
  }
  finally { loadingConfig.value = false }
})

watch(() => llmConfig.value.provider, (provider) => {
  if (loadingConfig.value) return
  ++ollamaRequest; ++geminiRequest
  isFetchingOllamaModels.value = false; isFetchingGeminiModels.value = false
  llmConfig.value.model = isCliProvider(provider) ? '' : defaultModel(provider)
  llmConfig.value.api_key = ''; llmConfig.value.api_url = null
  clearApiKey.value = false
  ollamaModels.value = []
  geminiModels.value = []
  if (provider === 'ollama') {
    fetchOllamaModels()
    return
  }
  // Gemini refresh is explicit after a provider switch: the current key may belong to another provider.

})

const {
  state: updaterState,
  progress: updaterProgress,
  currentVersion: updaterCurrentVersion,
  latestVersion: updaterLatestVersion,
  lastChecked: updaterLastChecked,
  errorMessage: updaterError,
  loadCurrentVersion,
  checkForUpdate,
  installAndRelaunch,
} = useAppUpdater()

onMounted(() => {
  loadCurrentVersion()
  loadUserSettings()
})

async function saveConfig() {
  isSaving.value = true

  try {
    llmConfig.value = await invoke<LlmConfig>('update_llm_config', {
      config: {
        provider: llmConfig.value.provider,
        model: llmConfig.value.model,
        api_key: llmConfig.value.api_key,
        api_url: llmConfig.value.api_url,
        clear_api_key: clearApiKey.value,
      },
    })
    savedProvider.value = llmConfig.value.provider
    clearApiKey.value = false
    toast.success('Settings saved')
  }
  catch (err) {
    toast.error('Failed to save settings', { description: err as string })
  }
  finally {
    isSaving.value = false
  }
}
</script>

<template>
  <div class="max-w-2xl mx-auto space-y-6">
    <div>
      <h1 class="text-lg font-semibold">Settings</h1>
      <p class="text-sm text-muted-foreground">Configure your AI model and preferences</p>
    </div>

    <Separator />

    <!-- AI Model Config -->
    <div class="space-y-4">
      <div>
        <h2 class="text-sm font-semibold">AI Model</h2>
        <p class="text-xs text-muted-foreground">
          Use an AI CLI already installed on your machine (no API key required) or connect directly with an API key.
        </p>
      </div>

      <!-- Mode Switcher: Local CLI vs API Key -->
      <div class="grid grid-cols-2 gap-2">
        <button
          type="button"
          class="flex items-start gap-2.5 rounded-md border p-3 text-left transition-colors"
          :class="aiMode === 'cli' ? 'border-primary bg-primary/5' : 'border-border hover:bg-muted/40'"
          :disabled="loadingConfig"
          @click="switchAiMode('cli')"
        >
          <Icon name="lucide:terminal" class="size-4 shrink-0 mt-0.5" :class="aiMode === 'cli' ? 'text-primary' : 'text-muted-foreground'" />
          <div class="min-w-0">
            <div class="text-sm font-medium flex items-center gap-1.5">
              Local AI CLI
              <Badge v-if="installedCliCount > 0" variant="secondary" class="text-[10px] px-1.5 py-0">
                {{ installedCliCount }} found
              </Badge>
            </div>
            <p class="text-xs text-muted-foreground mt-0.5">No API key needed. Uses your existing CLI login.</p>
          </div>
        </button>

        <button
          type="button"
          class="flex items-start gap-2.5 rounded-md border p-3 text-left transition-colors"
          :class="aiMode === 'api' ? 'border-primary bg-primary/5' : 'border-border hover:bg-muted/40'"
          :disabled="loadingConfig"
          @click="switchAiMode('api')"
        >
          <Icon name="lucide:key-round" class="size-4 shrink-0 mt-0.5" :class="aiMode === 'api' ? 'text-primary' : 'text-muted-foreground'" />
          <div class="min-w-0">
            <div class="text-sm font-medium">API Key / Server</div>
            <p class="text-xs text-muted-foreground mt-0.5">Optional. Connect to Gemini, OpenAI, Anthropic, or Ollama.</p>
          </div>
        </button>
      </div>

      <!-- Local CLI Configuration -->
      <template v-if="aiMode === 'cli'">
        <div class="space-y-2">
          <div class="flex items-center justify-between">
            <Label>Installed CLIs</Label>
            <Button
              size="sm"
              variant="ghost"
              class="h-6 px-2 text-xs gap-1"
              :disabled="loadingConfig || isDetectingClis"
              @click="scanInstalledClis(true)"
            >
              <Icon v-if="isDetectingClis" name="lucide:loader-2" class="size-3 animate-spin" />
              <Icon v-else name="lucide:refresh-cw" class="size-3" />
              Re-scan
            </Button>
          </div>

          <div class="space-y-1.5">
            <button
              v-for="cli in detectedClis"
              :key="cli.id"
              type="button"
              class="w-full flex items-center justify-between gap-3 rounded-md border px-3 py-2.5 text-left transition-colors"
              :class="llmConfig.provider === cli.id
                ? 'border-primary bg-primary/5'
                : cli.installed
                  ? 'border-border hover:bg-muted/40'
                  : 'border-border/60 opacity-60 hover:opacity-85'"
              :disabled="loadingConfig"
              @click="selectCliProvider(cli.id)"
            >
              <div class="min-w-0 flex-1">
                <div class="flex items-center gap-2">
                  <span class="text-sm font-medium">{{ cli.name }}</span>
                  <code class="text-[11px] rounded bg-muted px-1.5 py-0.5 text-muted-foreground">{{ cli.binary }}</code>
                  <Badge v-if="cli.installed" variant="secondary" class="text-[10px] px-1.5 py-0 text-green-600 dark:text-green-400">
                    Installed
                  </Badge>
                  <Badge v-else variant="outline" class="text-[10px] px-1.5 py-0 text-muted-foreground">
                    Not found
                  </Badge>
                </div>
                <p class="text-xs text-muted-foreground truncate mt-0.5">
                  {{ cli.installed && cli.path ? `${cli.path}${cli.version ? ` · ${cli.version}` : ''}` : cli.description }}
                </p>
              </div>
              <Icon
                v-if="llmConfig.provider === cli.id"
                name="lucide:check"
                class="size-4 shrink-0 text-primary"
              />
            </button>

            <!-- Custom CLI option -->
            <button
              type="button"
              class="w-full flex items-center justify-between gap-3 rounded-md border px-3 py-2.5 text-left transition-colors"
              :class="llmConfig.provider === 'cli_custom' ? 'border-primary bg-primary/5' : 'border-border hover:bg-muted/40'"
              :disabled="loadingConfig"
              @click="selectCliProvider('cli_custom')"
            >
              <div class="min-w-0 flex-1">
                <div class="flex items-center gap-2">
                  <span class="text-sm font-medium">Custom CLI</span>
                  <Badge variant="outline" class="text-[10px] px-1.5 py-0">Any executable</Badge>
                </div>
                <p class="text-xs text-muted-foreground mt-0.5">
                  Connect any local AI CLI command (reads prompt from stdin or via {prompt}).
                </p>
              </div>
              <Icon
                v-if="llmConfig.provider === 'cli_custom'"
                name="lucide:check"
                class="size-4 shrink-0 text-primary"
              />
            </button>
          </div>
        </div>

        <div class="space-y-2">
          <Label for="cli-model">Model override <span class="text-muted-foreground font-normal">(optional)</span></Label>
          <Input
            id="cli-model"
            v-model="llmConfig.model"
            :disabled="loadingConfig"
            placeholder="Leave blank to use the CLI's default model"
          />
        </div>

        <div class="space-y-2">
          <Label for="cli-path">
            {{ llmConfig.provider === 'cli_custom' ? 'CLI command' : 'Custom binary path' }}
            <span v-if="llmConfig.provider !== 'cli_custom'" class="text-muted-foreground font-normal">(optional)</span>
          </Label>
          <Input
            id="cli-path"
            :model-value="llmConfig.api_url ?? ''"
            :disabled="loadingConfig"
            :placeholder="llmConfig.provider === 'cli_custom'
              ? 'e.g. my-ai-cli --prompt {prompt}'
              : (selectedDetectedCli?.path || `Auto-detected (${selectedDetectedCli?.binary ?? 'cli'})`)"
            @update:model-value="llmConfig.api_url = String($event) || null"
          />
          <p v-if="llmConfig.provider === 'cli_custom'" class="text-xs text-muted-foreground">
            Use <code>{prompt}</code> where the prompt argument should go (and optional <code>{model}</code>), or omit it to pipe the prompt to stdin.
          </p>
        </div>

        <div class="flex items-center gap-2">
          <Button :disabled="isSaving || loadingConfig" @click="saveConfig">
            <Icon v-if="isSaving" name="lucide:loader-2" class="size-4 animate-spin" />
            <Icon v-else name="lucide:save" class="size-4" />
            Save Settings
          </Button>
          <Button
            variant="outline"
            :disabled="isTestingCli || loadingConfig"
            @click="testSelectedCli"
          >
            <Icon v-if="isTestingCli" name="lucide:loader-2" class="size-4 animate-spin" />
            <Icon v-else name="lucide:play" class="size-4" />
            {{ isTestingCli ? 'Testing…' : 'Test CLI' }}
          </Button>
        </div>
      </template>

      <!-- API Key / Server Configuration -->
      <template v-else>
        <div class="space-y-2">
          <Label for="llm-provider">Provider</Label>
          <Select v-model="llmConfig.provider" :disabled="loadingConfig">
            <SelectTrigger id="llm-provider">
              <SelectValue placeholder="Select provider" />
            </SelectTrigger>
            <SelectContent>
              <SelectItem v-for="p in providers" :key="p.id" :value="p.id">
                {{ p.name }}
              </SelectItem>
            </SelectContent>
          </Select>
        </div>

        <div class="space-y-2">
          <div class="flex items-center justify-between">
            <Label for="suggested-model">Suggested model</Label>
            <Button
              v-if="llmConfig.provider === 'ollama'"
              size="sm"
              variant="ghost"
              class="h-6 px-2 text-xs gap-1"
              :disabled="loadingConfig || isFetchingOllamaModels"
              @click="fetchOllamaModels"
            >
              <Icon v-if="isFetchingOllamaModels" name="lucide:loader-2" class="size-3 animate-spin" />
              <Icon v-else name="lucide:refresh-cw" class="size-3" />
              {{ ollamaModels.length > 0 ? `${ollamaModels.length} local models` : 'Fetch models' }}
            </Button>
            <Button
              v-else-if="llmConfig.provider === 'gemini'"
              size="sm"
              variant="ghost"
              class="h-6 px-2 text-xs gap-1"
              :disabled="loadingConfig || isFetchingGeminiModels || (!llmConfig.api_key && !keepsApiKey)"
              :title="(!llmConfig.api_key && !keepsApiKey) ? 'Enter your API key first' : 'Fetch the latest models from Google'"
              @click="fetchGeminiModels"
            >
              <Icon v-if="isFetchingGeminiModels" name="lucide:loader-2" class="size-3 animate-spin" />
              <Icon v-else name="lucide:refresh-cw" class="size-3" />
              {{ geminiModels.length > 0 ? `${geminiModels.length} models` : 'Fetch latest' }}
            </Button>
          </div>
          <template v-if="availableModels.length > 0 && llmConfig.provider !== 'custom'">
            <Select v-model="llmConfig.model" :disabled="loadingConfig">
              <SelectTrigger id="suggested-model">
                <SelectValue placeholder="Select model" />
              </SelectTrigger>
              <SelectContent>
                <SelectItem v-for="m in availableModels" :key="m" :value="m">
                  {{ m }}
                </SelectItem>
              </SelectContent>
            </Select>
          </template>
          <Label for="model-id">Model ID</Label>
          <Input id="model-id" v-model="llmConfig.model" :disabled="loadingConfig" placeholder="Enter an exact model ID" />
          <p class="text-xs text-muted-foreground">Suggestions checked {{ catalogUpdatedAt }}. You can enter another supported ID. Saved selections are preserved; fetching models only updates suggestions.</p>
          <p v-if="llmConfig.provider === 'ollama'" class="text-xs text-muted-foreground">Local suggestions require installation in Ollama. Fetch models to list installed tags.</p>
        </div>

        <div class="space-y-2">
          <Label for="llm-key">API Key</Label>
          <Input
            id="llm-key"
            v-model="llmConfig.api_key"
            type="password"
            :placeholder="keepsApiKey ? 'Saved key, leave blank to keep' : llmConfig.provider === 'ollama' ? 'Not required for Ollama' : 'Enter API key'"
            autocomplete="new-password"
            :disabled="loadingConfig || llmConfig.provider === 'ollama' || clearApiKey"
          />
          <p class="text-xs text-muted-foreground">
            Saved keys are encrypted using your OS credential store and used only by the Rust backend.
          </p>
        </div>

        <label v-if="llmConfig.has_api_key && savedProvider === llmConfig.provider" class="flex items-center gap-2 text-sm">
          <input v-model="clearApiKey" type="checkbox" :disabled="loadingConfig" />
          Remove saved API key
        </label>

        <div v-if="showApiUrl" class="space-y-2">
          <Label for="llm-url">API URL</Label>
          <Input
            id="llm-url"
            :model-value="llmConfig.api_url ?? ''"
            :disabled="loadingConfig"
            @update:model-value="llmConfig.api_url = String($event) || null"
            :placeholder="llmConfig.provider === 'ollama' ? 'http://localhost:11434' : 'https://your-api.com/v1'"
          />
        </div>

        <Button :disabled="isSaving || loadingConfig" @click="saveConfig">
          <Icon v-if="isSaving" name="lucide:loader-2" class="size-4 animate-spin" />
          <Icon v-else name="lucide:save" class="size-4" />
          Save Settings
        </Button>
      </template>
    </div>

    <Separator />

    <!-- AI Preferences -->
    <div class="space-y-4">
      <div>
        <h2 class="text-sm font-semibold">AI Preferences</h2>
        <p class="text-xs text-muted-foreground">
          Controls how much of a result set is sent to the AI when explaining results.
        </p>
      </div>

      <div class="space-y-2">
        <Label>Max rows sent to AI for result explanation</Label>
        <Input
          v-model.number="explainMaxRows"
          type="number"
          min="1"
          max="1000"
          placeholder="50"
        />
        <p class="text-xs text-muted-foreground">
          Only this many rows (plus per-column stats and a row count) are sent to the
          model — capped at ~8&nbsp;KB regardless. Lower it to reduce token cost; default is 50, max 1000.
        </p>
      </div>

      <Button :disabled="isSavingPrefs" @click="savePreferences">
        <Icon v-if="isSavingPrefs" name="lucide:loader-2" class="size-4 animate-spin" />
        <Icon v-else name="lucide:save" class="size-4" />
        Save Preferences
      </Button>
    </div>

    <Separator />

    <ConnectionBackup />

    <!-- Updates -->
    <div class="space-y-3">
      <div>
        <h2 class="text-sm font-semibold">Updates</h2>
        <p class="text-xs text-muted-foreground">
          Query Studio checks for new releases automatically a few times per day.
        </p>
      </div>

      <div class="flex items-center justify-between rounded-md border border-border p-3">
        <div class="space-y-0.5">
          <div class="text-sm font-medium">
            Current version
            <span class="text-muted-foreground">v{{ updaterCurrentVersion || '…' }}</span>
          </div>
          <div class="text-xs text-muted-foreground">
            <template v-if="updaterState === 'checking'">Checking for updates…</template>
            <template v-else-if="updaterState === 'available'">
              Update available: v{{ updaterLatestVersion }}
            </template>
            <template v-else-if="updaterState === 'downloading'">
              Downloading update… {{ updaterProgress }}%
            </template>
            <template v-else-if="updaterState === 'ready'">
              Update ready — restart to apply
            </template>
            <template v-else-if="updaterState === 'upToDate'">
              You're on the latest version.
            </template>
            <template v-else-if="updaterState === 'error'">
              <span class="text-destructive">{{ updaterError || 'Update failed' }}</span>
            </template>
            <template v-else-if="updaterLastChecked">
              Last checked {{ updaterLastChecked.toLocaleString() }}
            </template>
            <template v-else>
              Never checked.
            </template>
          </div>
        </div>

        <div class="flex items-center gap-2">
          <Button
            v-if="updaterState === 'available' || updaterState === 'ready'"
            size="sm"
            @click="installAndRelaunch"
          >
            <Icon name="lucide:rotate-cw" class="size-4" />
            {{ updaterState === 'ready' ? 'Restart now' : 'Install & restart' }}
          </Button>
          <Button
            size="sm"
            variant="outline"
            :disabled="updaterState === 'checking' || updaterState === 'downloading'"
            @click="checkForUpdate()"
          >
            <Icon
              v-if="updaterState === 'checking' || updaterState === 'downloading'"
              name="lucide:loader-2"
              class="size-4 animate-spin"
            />
            <Icon v-else name="lucide:refresh-cw" class="size-4" />
            Check for updates
          </Button>
        </div>
      </div>
    </div>

    <Separator />

    <div class="space-y-2">
      <h2 class="text-sm font-semibold text-muted-foreground">About</h2>
      <p class="text-sm text-muted-foreground">
        QueryStudio — AI-powered database management tool.
        Built with Tauri, Nuxt 4, and Shadcn Vue.
      </p>
    </div>
  </div>
</template>
