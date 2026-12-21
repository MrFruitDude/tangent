// Tangent on a Salesforce case page (INT-60 to INT-66).
//
// The component asks its Apex controller for a context: a short-lived token, signed with the
// shared secret only Salesforce and Tangent hold, that names this case, the user, and the
// Tangent permission set they have. It frames the page the Tangent server hosts and hands it
// the context with postMessage, to that server's origin only. Everything the user sees and
// does happens on the Tangent page, which checks the context on every call; this component
// never reads Tangent data itself.
import { LightningElement, api } from 'lwc';
import getContext from '@salesforce/apex/TangentCaseController.context';

// Contexts live ten minutes; ask for a new one before that.
const REFRESH_MS = 8 * 60 * 1000;

export default class TangentCase extends LightningElement {
    @api recordId;

    frameUrl;
    error;
    height = 320;
    context;
    origin;
    timer;
    onWindowMessage = (event) => this.handleMessage(event);

    get frameStyle() {
        return `width: 100%; border: 0; display: block; height: ${this.height}px;`;
    }

    connectedCallback() {
        window.addEventListener('message', this.onWindowMessage);
        this.load();
        // eslint-disable-next-line @lwc/lwc/no-async-operation
        this.timer = setInterval(() => this.load(), REFRESH_MS);
    }

    disconnectedCallback() {
        window.removeEventListener('message', this.onWindowMessage);
        clearInterval(this.timer);
    }

    async load() {
        try {
            const r = await getContext({ caseId: this.recordId });
            this.context = r.context;
            this.origin = new URL(r.server).origin;
            const url = `${r.server}/support/salesforce/component?case=${encodeURIComponent(this.recordId)}`;
            if (this.frameUrl !== url) this.frameUrl = url;
            this.error = undefined;
            this.send();
        } catch (e) {
            this.error = (e && e.body && e.body.message) || (e && e.message) || 'Tangent could not be loaded.';
        }
    }

    handleFrameLoad() {
        this.send();
    }

    send() {
        const frame = this.refs && this.refs.frame;
        if (!frame || !frame.contentWindow || !this.context || !this.origin) return;
        frame.contentWindow.postMessage({ tangentCase: this.recordId, tangentContext: this.context }, this.origin);
    }

    handleMessage(event) {
        if (event.origin !== this.origin || !event.data || typeof event.data !== 'object') return;
        const d = event.data;
        if (d.tangentHeight) this.height = Math.min(Math.max(Number(d.tangentHeight) || 0, 160), 1200);
        if (d.tangentReady) this.send();
        if (d.tangentNeedsContext) this.load();
    }
}
