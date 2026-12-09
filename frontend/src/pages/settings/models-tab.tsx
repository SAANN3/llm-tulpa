import {useState} from 'react'
import {EngineSetup} from '../../components/engine-setup.tsx'
import {Button} from '../../components/primitives'
import {ConfirmPopup} from '../../components/popups/base/confirm-popup.tsx'
import {ActiveModelField, DebugField, HfTokenField, SettingsRow, SettingsSection, ThinkingDefaultField} from '../../components/settings-fields.tsx'
import {restartRuntime} from '../../api/runtime/restart.ts'
import {useAuth} from '../../context/use-auth.ts'
import {useSettings} from '../../context/use-settings.ts'
import {useDebug} from '../../hooks/use-debug.ts'
import {setDebug} from '../../utils/debug.ts'
import {errorReason} from '../../utils/error-reason.ts'

/** The model new chats start on, the keys for downloading models, and this browser's debug switch. Each applies at
 * once, apart from the Save of the other tabs. The owner can also replace the llama.cpp build and restart its server. */
export const ModelsTab = () => {
    const {settings, setSettings} = useSettings()
    const {user} = useAuth()
    const debug = useDebug()
    const owner = user?.role === 'owner'
    const [restarting, setRestarting] = useState(false)
    const [confirmRestart, setConfirmRestart] = useState(false)
    const [restartError, setRestartError] = useState<string | null>(null)

    const onRestart = async () => {
        setConfirmRestart(false)
        setRestarting(true)
        setRestartError(null)
        try {
            await restartRuntime()
        } catch (e) {
            setRestartError(errorReason(e, 'Could not restart the model server.'))
        } finally {
            setRestarting(false)
        }
    }

    return (<>
        <SettingsSection title="Models & keys">
            <ActiveModelField
                provider={settings?.llm_provider ?? 'ollama'}
                model={settings?.active_model ?? null}
                launchProfileId={settings?.launch_profile_id ?? null}
                onChosen={(llm_provider, active_model, launch_profile_id) => setSettings({llm_provider, active_model, launch_profile_id})}
            />
            <ThinkingDefaultField provider={settings?.llm_provider ?? 'ollama'} model={settings?.active_model ?? null}/>
            <HfTokenField hasToken={settings?.has_hf_token ?? false} onSave={(hf_token) => setSettings({hf_token})}/>
            <DebugField enabled={debug} onToggle={setDebug}/>
        </SettingsSection>
        {owner ? (
            <SettingsSection title="llama.cpp">
                <EngineSetup onInstalled={() => undefined}/>
                <SettingsRow label="Model server" help={restartError ?? 'Stop llama.cpp and start the same launch again. A turn that is running has to finish first.'} accent={restartError != null}>
                    <Button variant="secondary" text={restarting ? 'Restarting…' : 'Restart'} disabled={restarting} onClicked={() => setConfirmRestart(true)}/>
                </SettingsRow>
            </SettingsSection>
        ) : null}
        <ConfirmPopup open={confirmRestart} title="Restart the model server" confirmLabel="Restart"
                      message="The loaded model stops and starts again. A chat in the middle of a reply has to finish first."
                      onConfirm={() => void onRestart()} onClose={() => setConfirmRestart(false)}/>
    </>)
};
