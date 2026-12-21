import React, { lazy, Suspense } from 'react';
import { createRoot } from 'react-dom/client';
import { LabDrasiProvider } from './drasi/LabDrasiProvider';
import { LiveApp } from './App';
import { graphPath } from './labGraph';
import { queryIds } from './rows';
import '@drasi/react/styles.css';
import './style.css';

// Each output is a query output port that the SSE reaction binds to its alias.
const outputs = queryIds.map(id => ({ id, component: id, port: 'out' }));
// The control service serves the reaction's stream and snapshots, and the lab's /graph, at the page's origin.
const endpoint = `${location.origin}/events/gpu-demo`;
const snapshotUrl = (id: string) => `${location.origin}/snapshot/${encodeURIComponent(id)}`;
const graphUrl = `${location.origin}${graphPath}`;

const MockApp = import.meta.env.DEV && import.meta.env.MODE === 'mock'
  ? lazy(() => import('./mock/MockApp')) : null;
const root = document.getElementById('root');
if (!root) throw new Error('Missing application root');
createRoot(root).render(<React.StrictMode>{MockApp
  ? <Suspense fallback={<p>Loading mock UI preview…</p>}><MockApp/></Suspense>
  : <LabDrasiProvider outputs={outputs} reactionId="gpu-demo-ui" endpoint={endpoint} snapshotUrl={snapshotUrl}
      graphUrl={graphUrl}><LiveApp/></LabDrasiProvider>
}</React.StrictMode>);
