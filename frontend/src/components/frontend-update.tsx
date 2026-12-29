import {useEffect, useState} from 'react'
import {Button, Label} from './primitives'
import {debugLog} from '../utils/debug'
import '../styles/frontend-update.scss'

const entryScript = (page: Document) => page.querySelector('script[type="module"][src]')?.getAttribute('src')

/** A failed import can also mean a temporary outage. Offer a reload only if the entry script changed. */
export const FrontendUpdate = () => {
    const [available, setAvailable] = useState(false)

    useEffect(() => {
        const current = entryScript(document)
        if (!current) return
        const controller = new AbortController()
        let checking = false
        const check = async () => {
            if (checking) return
            checking = true
            try {
                const response = await fetch('/index.html', {cache: 'no-store', signal: controller.signal})
                if (!response.ok) return
                const page = new DOMParser().parseFromString(await response.text(), 'text/html')
                const latest = entryScript(page)
                if (latest && latest !== current) {
                    setAvailable(true)
                    window.removeEventListener('vite:preloadError', check)
                }
            } catch (error) {
                if (!controller.signal.aborted) debugLog('frontend', 'version check failed', error)
            } finally {
                checking = false
            }
        }
        window.addEventListener('vite:preloadError', check)
        return () => {
            window.removeEventListener('vite:preloadError', check)
            controller.abort()
        }
    }, [])

    if (!available) return null
    return (
        <aside role="status" className="frontend-update">
            <Label text="A new version is available"/>
            <Button text="Reload" onClicked={() => window.location.reload()}/>
            <Button variant="secondary" title="Dismiss" text="×" onClicked={() => setAvailable(false)}/>
        </aside>
    )
}
