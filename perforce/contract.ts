/**
 * The shapes the frame reads from this plugin's own service (`service/service.mjs`).
 *
 * Declared here rather than imported from the service, because the service is plain JavaScript
 * that runs in a Node child and the frame is a sandboxed document: the two share a wire contract,
 * not a module. These are the fields the frame relies on; the service may send more.
 */

/** One file opened in, or carried by, a changelist. */
export interface PerforceFile {
  readonly depotFile: string;
  /** The path under the client root, for display. Absent when the server did not say. */
  readonly path?: string;
  readonly action?: string;
  readonly rev?: string;
  readonly type?: string;
  /** A `+l` file type: opened exclusively, so nobody else can open it. */
  readonly exclusive?: boolean;
}

/** The changelist this chat is bound to, as `status` reports it. */
export interface BoundChange {
  readonly change: string;
  readonly files: number;
  readonly boundAt: number;
  /** The changelist is no longer pending in this client: submitted, deleted, or never this client's. */
  readonly stale?: boolean;
}

/** `status`: connected, or the reason it is not. Never carries an absolute path. */
export type PerforceStatus =
  | {
    readonly connected: true;
    readonly server?: string;
    readonly user?: string;
    readonly client?: string;
    readonly stream?: string;
    readonly host?: string;
    readonly serverVersion?: string;
    readonly loggedIn?: boolean;
    readonly boundChange?: BoundChange;
  }
  | {
    readonly connected: false;
    /** `P4_NO_CLIENT`, `P4_NOT_FOUND`, `P4_NOT_LOGGED_IN`, `NO_WORKSPACE`, or a failure code. */
    readonly code?: string;
    readonly error?: string;
    readonly boundChange?: BoundChange;
  };

/** `changelist`: one changelist and its files. */
export interface PerforceChange {
  readonly change: string;
  readonly description?: string;
  readonly status?: string;
  readonly user?: string;
  readonly files?: readonly PerforceFile[];
}

/** One row of `changelists` or `shelves`. */
export interface PerforceChangeRow {
  readonly change: string;
  readonly description: string;
  readonly shelved?: boolean;
  readonly user?: string;
  readonly bound?: boolean;
  readonly files?: readonly PerforceFile[];
}

/** What the daemon wraps every service answer in. The frame unwraps it in exactly one place. */
export type ServiceEnvelope<T> =
  | { readonly ok: true; readonly value: T }
  | { readonly ok: false; readonly error?: { readonly code?: string; readonly message?: string } };
