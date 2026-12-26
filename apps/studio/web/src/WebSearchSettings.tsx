import { useEffect, useRef, useState } from 'react';
import { ApiError, request } from './api';
import { isAccessRefusal, userMessage } from './api-errors.mjs';
import { Field, Choice, formClass } from './admin/AdminControls';
import { PanelContentHeader } from './components/PanelContentHeader';
import { SettingsActions, SettingsNote } from './components/SettingsSection';
import { Input } from './components/ui/input';
import { Button } from './components/ui/button';
import { toast } from './components/ui/sonner';
import { LoadingPulse } from './components/LoadingPulse';

import { effectiveHash, subscribeNavigation } from './navigation.mjs';
import { settingsPageFromHash } from './settings-route';
import { useSettingsPage, type SettingEntry } from './useSettingsPage';

function linkedControl() {
  const hash = effectiveHash();
  const query = hash.indexOf('?');
  if (query < 0 || settingsPageFromHash(hash) !== 'web-search') return '';
  const control = new URLSearchParams(hash.slice(query + 1)).get('control');
  return control === 'provider' || control === 'server-address' || control === 'api-key' ? control : '';
}

type Settings = { provider: string; serverUrl: string | null; hasApiKey: boolean };
const endpoint = '/api/v1/web-search';
const providers = [
  { id: 'auto', name: 'Automatic' }, { id: 'off', name: 'Off' }, { id: 'brave', name: 'Brave' },
  { id: 'tavily', name: 'Tavily' }, { id: 'exa', name: 'Exa' },
  { id: 'searxng', name: 'SearXNG' },
];
function savedSettings(entries?: SettingEntry[]): Settings {
  const value = (key: string) => entries?.find(entry => entry.key === `web-search/${key}`)?.value;
  const [provider, server, key] = [value('provider'), value('server-address'), value('api-key')];
  return { provider: typeof provider === 'string' ? provider : 'auto', serverUrl: typeof server === 'string' ? server : null, hasApiKey: typeof key === 'object' && !!key?.present };
}
export function WebSearchSettings() {
  const { query, replaceValue } = useSettingsPage('instance', 'current', 'web-search');
  const [draftProvider, setProvider] = useState<string | null>(null);
  const [draftServer, setServer] = useState<string | null>(null);
  const [key, setKey] = useState('');
  // The saved settings the draft started from; a later read never moves them, so the save can tell they changed.
  const [startedFrom, setStartedFrom] = useState<Settings | null>(null);
  const [error, setError] = useState('');
  const [saveRefused, setRefused] = useState(false);
  const [busy, setBusy] = useState(false);

  const [control, setControl] = useState(linkedControl);
  const [focused, setFocused] = useState('');
  const providerControl = useRef<HTMLButtonElement>(null);
  const serverInput = useRef<HTMLInputElement>(null);
  const keyInput = useRef<HTMLInputElement>(null);
  const entries = query.data?.entries;
  const savedProvider = entries?.find(entry => entry.key === 'web-search/provider')?.value;
  const savedServer = entries?.find(entry => entry.key === 'web-search/server-address')?.value;
  const keyPresence = entries?.find(entry => entry.key === 'web-search/api-key')?.value;
  const loaded = !query.isPending;
  const refused = saveRefused || (query.isError && isAccessRefusal(query.error)) || entries?.length === 0;
  const showForm = typeof savedProvider === 'string' && !refused;
  const provider = draftProvider ?? (typeof savedProvider === 'string' ? savedProvider : 'auto');
  const server = draftServer ?? (typeof savedServer === 'string' ? savedServer : '');
  const readError = query.isError ? userMessage(query.error) : entries?.length === 0 ? 'You do not have access to this action.' : '';
  useEffect(() => {
    return subscribeNavigation(() => { setFocused(''); setControl(linkedControl()); });
  }, []);
  // A save or a provider change never moves the person's focus; a control the link names is focused once it is
  // on screen, which waits for the provider that reveals it.
  useEffect(() => {
    if (!showForm || !control || focused === control) return;
    const target = control === 'provider' ? providerControl.current : control === 'server-address' ? serverInput.current : keyInput.current;
    if (!target) return;
    target.focus();
    setFocused(control);
  }, [control, focused, showForm, provider]);
  const needsKey = ['brave', 'tavily', 'exa'].includes(provider);
  const retainedKey = savedProvider === provider && typeof keyPresence === 'object' && keyPresence?.present;
  function startDraft() {
    setStartedFrom(current => current ?? savedSettings(entries));
    setProvider(current => current ?? provider);
    setServer(current => current ?? server);
  }
  async function save(event: React.FormEvent) {
    event.preventDefault();
    if (busy || !showForm) return;
    setBusy(true); setError(''); startDraft();
    try {
      const saved = await request<Settings>(endpoint, { method: 'PUT', body: JSON.stringify({ provider, serverUrl: provider === 'searxng' ? server : null, apiKey: key || null, expected: startedFrom ?? savedSettings(entries) }) });
      await replaceValue('web-search/provider', saved.provider);
      await replaceValue('web-search/server-address', saved.serverUrl);
      await replaceValue('web-search/api-key', { present: saved.hasApiKey });
      setProvider(null); setServer(null); setKey(''); setStartedFrom(null);
      toast.success('Web search settings saved.', { id: 'settings:web-search' });
    } catch (failure) {
      setError(userMessage(failure));
      if (isAccessRefusal(failure)) setRefused(true);
      if (failure instanceof ApiError && failure.status === 409) {
        const { data, isError } = await query.refetch();
        if (!isError && data) {
          const now = savedSettings(data.entries);
          setStartedFrom(now);
          const name = providers.find(item => item.id === now.provider)?.name ?? now.provider;
          setError(`${now.serverUrl ? `${name} at ${now.serverUrl}` : name} was saved after you opened this page. Save again to replace it with yours.`);
        }
      }
    } finally { setBusy(false); }
  }
  return <section className="grid min-w-0 gap-5" aria-label="Web search">
    <PanelContentHeader title="Web search" />
    {!loaded && <LoadingPulse label="Loading Web search…" />}
    {loaded && showForm && <>
      <SettingsNote>Choose how Chief and coding agents search the web. They can still read public links when search is off.</SettingsNote>
      <form className={formClass} onSubmit={save} aria-describedby={error ? 'web-search-error' : undefined}>
        <fieldset disabled={busy} className="grid min-w-0 gap-4">
          <Choice label="Provider" triggerRef={providerControl} value={provider} items={providers} onValueChange={value => { startDraft(); setProvider(value); setKey(''); }} />
          {provider === 'auto' && <p className="text-muted-foreground">Claude, GPT and models on OpenRouter use their search automatically, billed with the model. For other models, choose a provider. The model’s provider handles page access and citations without Hamster’s link and address checks.</p>}
          {needsKey && <Field label="API key"><Input ref={keyInput} type="password" autoComplete="new-password" value={key} onChange={event => { startDraft(); setKey(event.target.value); }} required={!retainedKey} placeholder={retainedKey ? 'Saved · enter a new key to replace' : 'Enter API key'} /></Field>}
          {provider === 'searxng' && <Field label="Server address"><Input ref={serverInput} type="url" value={server} onChange={event => { startDraft(); setServer(event.target.value); }} required placeholder="https://search.example.com" /></Field>}
        </fieldset>
        {error && <p id="web-search-error" role="alert" className="text-destructive">{error}</p>}
        <SettingsActions busy={busy} />
      </form>
    </>}
    {loaded && !showForm && <div className="grid gap-2">
      {(error || readError) && <p role="alert" className="text-sm text-destructive">{error || readError}</p>}
      {!refused && <Button variant="secondary" className="justify-self-start" onClick={() => window.location.reload()}>Reload</Button>}
    </div>}
  </section>;
}
