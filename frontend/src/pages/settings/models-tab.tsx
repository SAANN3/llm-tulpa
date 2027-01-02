import {useNavigate} from 'react-router-dom'
import {Button} from '../../components/primitives'
import {ActiveModelField, DebugField, HfTokenField, SettingsRow, SettingsSection, ThinkingDefaultField} from '../../components/settings-fields.tsx'
import {useAuth} from '../../context/use-auth.ts'
import {useSettings} from '../../context/use-settings.ts'
import {useDebug} from '../../hooks/use-debug.ts'
import {setDebug} from '../../utils/debug.ts'

/** The model new chats start on, the keys for downloading models, and this browser's debug switch. Each applies at
 * once, apart from the Save of the other tabs. Installing/updating llama.cpp and managing custom inference engines
 * live on `/models/engines`. */
export const ModelsTab = () => {
    const navigate = useNavigate()
    const {settings, setSettings} = useSettings()
    const {user} = useAuth()
    const debug = useDebug()
    const owner = user?.role === 'owner'
    const provider = settings?.llm_provider ?? 'llama-cpp'

    return (
        <SettingsSection title="Models & keys">
            <ActiveModelField
                provider={provider}
                model={settings?.active_model ?? null}
                launchProfileId={settings?.launch_profile_id ?? null}
                onChosen={(llm_provider, active_model, launch_profile_id) => setSettings({llm_provider, active_model, launch_profile_id})}
            />
            <ThinkingDefaultField provider={provider} model={settings?.active_model ?? null}/>
            <HfTokenField hasToken={settings?.has_hf_token ?? false} onSave={(hf_token) => setSettings({hf_token})}/>
            <DebugField enabled={debug} onToggle={setDebug}/>
            {owner ? (
                <SettingsRow
                    label="Inference engines"
                    help="Install or update built-in llama.cpp, configure custom engines (Strata, vLLM, external URLs), and manage model profiles."
                >
                    <Button variant="secondary" text="Open Engines" onClicked={() => navigate('/models/engines')}/>
                </SettingsRow>
            ) : null}
        </SettingsSection>
    )
};
