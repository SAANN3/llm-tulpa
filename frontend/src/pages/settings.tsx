import {useEffect, useRef, useState} from 'react'
import {useNavigate, useParams} from 'react-router-dom'
import '../styles/settings.scss'
import {Frame} from '../components/frame.tsx'
import {Button, Div} from '../components/primitives'
import {TypewriterLabel} from '../components/typewriter-label.tsx'
import {useSettings} from '../context/use-settings.ts'
import {useDocumentTitle} from '../hooks/use-document-title.ts'
import {useGoBack} from '../hooks/use-go-back.ts'
import {parseFold} from '../utils/parse-fold.ts'
import {parseMaxTurnSteps} from '../utils/parse-max-turn-steps.ts'
import {validateTimezone} from '../utils/validate-timezone.ts'
import {AppearanceTab} from './settings/appearance-tab.tsx'
import {BehaviourTab} from './settings/behaviour-tab.tsx'
import {draftOf, type SettingsDraft} from './settings/draft.ts'
import {ModelsTab} from './settings/models-tab.tsx'
import {ProfileTab} from './settings/profile-tab.tsx'
import {VoiceTab} from './settings/voice-tab.tsx'
import {PluginTab} from '../components/plugin-tab.tsx'
import {usePluginTabs} from '../hooks/use-plugin-tabs.ts'

const BASE_TABS = [
    {id: 'behaviour', label: 'Behaviour'},
    {id: 'appearance', label: 'Appearance'},
    {id: 'profile', label: 'Profile'},
    {id: 'models', label: 'Models & keys'},
    {id: 'voice', label: 'Voice'},
]

/** The user's settings in five tabs, and the tab of each enabled plugin that has one, the tab in the address (`/settings/appearance`). Behaviour and Profile are
 * saved together with Save; Appearance (kept in this browser), Models & keys and Voice apply as they are changed. */
const Settings = () => {
    useDocumentTitle('Settings')
    const navigate = useNavigate()
    const {tab: tabSlug} = useParams()
    // The enabled plugins' own tabs come after the fixed ones, and appear and go as plugins are switched on and off
    const pluginTabs = usePluginTabs()
    const TABS = [...BASE_TABS, ...pluginTabs.tabs.map((t) => ({id: t.id, label: t.title}))]
    // An address that names no tab opens the first; while the plugins' tabs are still being read it may name one of those
    const tab = TABS.find((t) => t.id === tabSlug)?.id ?? (!pluginTabs.loaded && tabSlug ? tabSlug : TABS[0].id)
    const pluginTab = pluginTabs.tabs.find((t) => t.id === tab)
    const {settings, setSettings} = useSettings()
    const [draft, setDraft] = useState<SettingsDraft>(() => draftOf(settings))
    const onDraft = (change: Partial<SettingsDraft>) => setDraft((now) => ({...now, ...change}))
    const onBack = useGoBack()

    // The form is filled once, when the settings arrive on a reload. Later changes (the Models & keys tab saves as you
    // click) must not overwrite what is typed and not yet saved.
    const draftFilled = useRef(settings != null)
    useEffect(() => {
        if (settings && !draftFilled.current) {
            draftFilled.current = true
            setDraft(draftOf(settings))
        }
    }, [settings])

    const tz = validateTimezone(draft.timezoneText)
    const steps = parseMaxTurnSteps(draft.maxTurnStepsText)
    const fold = parseFold(draft.foldMode, draft.foldPercentText, draft.foldTokensText)
    const saveDisabled = draft.name.trim().length === 0 || !tz.valid || !steps.valid || !fold.valid

    const onSave = async () => {
        if (saveDisabled) return
        await setSettings({
            name: draft.name.trim(),
            timezone: Number(draft.timezoneText),
            notifications_enabled: draft.notifications,
            auto_confirm: draft.autoConfirm,
            trim_old_thinking: draft.trimOldThinking,
            suggest_next: draft.suggestNext,
            max_turn_steps: steps.value,
            fold_mode: draft.foldMode,
            fold_fraction: fold.fraction,
            fold_tokens: fold.tokens,
            memory_enabled: draft.memoryEnabled,
            memory_max_entries: draft.memoryMaxEntries,
            memory_slice_chars: draft.memorySliceChars,
        })
        onBack()
    }

    return (
        <Div className="page center vbox settings">
            <TypewriterLabel className="settings__title" text="[ Settings ]" charIntervalMs={30}/>
            <Frame className="settings__panel" bodyClassName="settings__body" tabs={TABS} activeTab={tab}
                   onTab={(id) => navigate(`/settings/${id}`, {replace: true})}
                   actions={[]} onEscape={onBack} escapeLabel="back">
                <Div className={`settings__content${tab === 'appearance' ? ' settings__content--fill' : ''}`}>
                    {tab === 'behaviour' ? <BehaviourTab draft={draft} onDraft={onDraft}/> : null}
                    {tab === 'appearance' ? <AppearanceTab/> : null}
                    {tab === 'profile' ? <ProfileTab draft={draft} onDraft={onDraft}/> : null}
                    {tab === 'models' ? <ModelsTab/> : null}
                    {tab === 'voice' ? <VoiceTab/> : null}
                    {pluginTab ? <PluginTab pluginName={pluginTab.plugin_name} pluginSubname={pluginTab.plugin_subname}/> : null}
                </Div>
                <Div className="settings__actions">
                    <Button className="settings__action" variant="secondary" text="Back" onClicked={onBack}/>
                    <Button className="settings__action" text="Save" onClicked={onSave} disabled={saveDisabled}/>
                </Div>
            </Frame>
        </Div>
    )
};

export default Settings
