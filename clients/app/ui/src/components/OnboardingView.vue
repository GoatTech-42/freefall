<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import type { Api } from '../api'
import { format, t } from '../i18n'
import type { OnboardingStepName, OnboardingView, PermissionRow, SettingsView } from '../types'
import { useProvider } from '../useProvider'
import CloseButton from './CloseButton.vue'
import FreefallMark from './FreefallMark.vue'
import Icon from './Icon.vue'
import Kbd from './Kbd.vue'
import KeyField from './KeyField.vue'
import ModelNotes from './ModelNotes.vue'
import ProviderMenu from './ProviderMenu.vue'
import ShareFacts from './ShareFacts.vue'

// First run: pick a model, what is sent, ready. The backend holds the order and
// the gates (a model that can run, then the consent); this view only shows them.
type OnbApi = Pick<
  Api,
  'onboarding' | 'settingsSet' | 'settingsGet' | 'acceptConsent' | 'keySet' | 'keyCheck' | 'openKeyPage' | 'chatgptCheck' | 'permissionsCheck' | 'hideWindow'
>
const props = defineProps<{ api: OnbApi; view: SettingsView }>()
/** `finished` with true: show a dry run of a sample task next. */
const emit = defineEmits<{ settings: [SettingsView]; finished: [sample: boolean] }>()

const STEPS: OnboardingStepName[] = ['agent', 'share', 'ready']
const flow = ref<OnboardingView | null>(null)
const perms = ref<PermissionRow[]>([])
const problem = ref('')
const busy = ref(false)
const key = ref<InstanceType<typeof KeyField>>()
const step = computed(() => flow.value?.flow.step ?? 'agent')
const number = computed(() => STEPS.indexOf(step.value) + 1)
const model = useProvider(props.api, () => props.view, (v) => emit('settings', v))
const { id, provider, waiting, checking, signIn } = model
/** An own server is set up in Settings; here it shows only when it is in use. */
const offered = computed(() => props.view.providers.filter((p) => p.id !== 'server' || id.value === 'server'))
const needsKey = computed(() => !!provider.value?.key_account)
const asksKey = computed(() => needsKey.value && (!props.view.model_ready || props.view.key_state === 'unreadable'))
// What is fine needs no line; an administrator window is the one limit worth knowing.
const rows = computed(() => perms.value.filter((r) => r.state !== 'ok' && (r.state !== 'info' || r.id === 'elevated')))

async function act(a: 'state' | 'next' | 'back' | 'later', sample = false) {
  flow.value = await props.api.onboarding(a)
  if (flow.value.flow.finished) emit('finished', sample)
  else if (flow.value.flow.step === 'ready') await loadPerms()
}
async function loadPerms() {
  perms.value = await props.api.permissionsCheck()
}
/** One press at a time; what fails is said on the page. */
async function once(f: () => Promise<void>) {
  if (busy.value) return
  busy.value = true
  problem.value = ''
  try {
    await f()
  } catch (e) {
    problem.value = String(e)
  } finally {
    busy.value = false
  }
}
const toShare = (force = false) =>
  once(async () => {
    if (waiting.value && !(await model.recheck())) {
      problem.value = t('onb.codex_first')
      return
    }
    if (needsKey.value && (asksKey.value || key.value?.filled)) {
      if (!(await key.value?.save(force))) return
    }
    await act('next')
  })
/** The key works, but its account cannot pay for a request: a dry run would only fail. */
const noCredit = ref(false)
async function saved(limited: boolean) {
  noCredit.value = limited
  emit('settings', await props.api.settingsGet())
}
watch(id, () => (noCredit.value = false))
const agree = () =>
  once(async () => {
    if (!props.view.consent_covered) emit('settings', await props.api.acceptConsent())
    await act('next')
  })
onMounted(() => once(() => act('state')))
</script>

<template>
  <section class="win" data-testid="onboarding">
    <div class="sky" data-tauri-drag-region><FreefallMark :size="52" data-tauri-drag-region /><CloseButton :api="api" /></div>
    <template v-if="flow">
      <div class="body setb">
        <div class="col">
          <div class="dash">
            <i v-for="n in STEPS.length" :key="n" :class="{ on: n <= number }"></i>
            <span data-testid="onb-step">{{ format('onb.step', { n: number, total: STEPS.length }) }}</span>
          </div>

          <div v-if="step === 'agent'" data-testid="page-agent">
            <h1>{{ t('onb.agent.title') }}</h1>
            <p class="lede">{{ t(needsKey ? 'onb.agent.text' : 'onb.agent.text.keyless') }}</p>
            <div class="gap-t">
              <span class="lb">{{ t('models.provider') }}</span>
              <ProviderMenu :providers="offered" :model-value="id" @update:model-value="(p) => once(() => model.pick(p))" />
            </div>
            <div class="panel card">
              <KeyField v-if="provider && needsKey" ref="key" :api="api" :provider="provider" :saved="view.key_state === 'saved'" @saved="saved" @submit="toShare" />
              <ModelNotes v-else :id="id" :sign-in="signIn" :checking="checking" @recheck="once(async () => void (await model.recheck()))" />
            </div>
          </div>

          <div v-else-if="step === 'share'" data-testid="page-share">
            <h1>{{ t('onb.share.title') }}</h1>
            <p class="lede">{{ t(view.consent_covered ? 'share.agreed' : 'share.nothing_yet') }}</p>
            <ShareFacts :view="view" />
          </div>

          <div v-else data-testid="page-ready">
            <h1>{{ t('onb.ready.title') }}</h1>
            <p class="lede">{{ t('onb.ready.text') }}</p>
            <dl class="facts panel">
              <div>
                <dt>{{ t('onb.talk') }}</dt>
                <dd v-if="view.speech.state === 'off'" data-testid="talk-off">{{ t('onb.talk.off') }}</dd>
                <dd v-else-if="view.hotkey.state === 'global'">{{ t('onb.talk.hold') }} <Kbd :keys="view.talk_display" /> {{ t('onb.talk.anywhere') }}</dd>
                <dd v-else-if="view.hotkey.state === 'wayland'">{{ t('talk.wayland') }}</dd>
                <dd v-else>{{ format('talk.failed', { detail: view.hotkey.detail }) }}</dd>
              </div>
              <div v-for="r in rows" :key="r.id" :data-perm="r.id" :class="{ warn: r.state === 'missing' }">
                <dt>{{ t('perm.' + r.id + '.title') }}</dt><dd>{{ t('perm.' + r.id + '.' + r.state) }}</dd>
              </div>
              <div><dt>{{ t('share.stop') }}</dt><dd>{{ t('share.stop.text') }}</dd></div>
            </dl>
            <p v-if="noCredit && provider" class="mute gap-t" data-testid="no-credit">{{ format('onb.no_credit', { name: provider.name }) }}</p>
            <div class="rowf wraps gap-t">
              <button v-if="rows.some((r) => r.state === 'missing')" type="button" class="btn" data-testid="recheck" @click="once(loadPerms)">{{ t('recheck') }}</button>
              <button v-if="!noCredit" type="button" class="btn" data-testid="practice-run" :disabled="!flow.may_send || busy" @click="once(() => act('next', true))"><Icon name="play" :size="14" />{{ t('onb.practice.run') }}</button>
              <span v-if="!noCredit" class="mute sm">{{ t('onb.practice.text') }}</span>
            </div>
          </div>
          <p v-if="problem" class="err" role="alert">{{ problem }}</p>
        </div>
      </div>
      <footer class="foot">
        <div class="col">
          <button v-if="step === 'agent'" type="button" class="btn quiet" data-action="later" :disabled="busy" @click="once(() => act('later'))">{{ t('onb.later') }}</button>
          <button v-else-if="flow.can_back" type="button" class="btn quiet" data-action="back" @click="once(() => act('back'))">{{ t('onb.back') }}</button>
          <span class="grow"></span>
          <button v-if="step === 'agent'" type="button" class="btn pri" data-action="next" :disabled="busy" @click="toShare()">
            {{ busy && key?.busy ? t('key.checking') : t(asksKey ? 'onb.save_next' : 'onb.next') }}
          </button>
          <button v-else-if="step === 'share'" type="button" class="btn pri" data-action="next" data-testid="accept" :disabled="busy" @click="agree">{{ t(view.consent_covered ? 'onb.next' : 'onb.agree') }}</button>
          <button v-else type="button" class="btn pri" data-action="next" :disabled="busy" @click="once(() => act('next'))">{{ t('onb.finish') }}</button>
        </div>
      </footer>
    </template>
  </section>
</template>
