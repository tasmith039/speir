/** Anything microsearch refused. `reason` is its own explanation. */
export class MicrosearchError extends Error {
  /** The HTTP status, such as 400. */
  readonly status: number;
  /** The kind of error, named as Elasticsearch names it: `mapper_parsing_exception`, for example. */
  readonly type: string;
  readonly reason: string;
  constructor(status: number, type: string, reason: string, request?: string) {
    super(request ? `${reason} (${request})` : reason);
    this.name = new.target.name;
    this.status = status;
    this.type = type;
    this.reason = reason;
  }
}

/** The record or the index doesn't exist. */
export class NotFoundError extends MicrosearchError {}

/** `insert` found a record with that id already. */
export class ConflictError extends MicrosearchError {}

/** Elasticsearch has it and microsearch doesn't. */
export class UnsupportedError extends MicrosearchError {}

/** No answer: the server isn't running, can't be reached, or took too long. */
export class ConnectionError extends Error {
  constructor(message: string, cause: unknown) {
    super(message, { cause });
    this.name = 'ConnectionError';
  }
}

export interface Failure {
  /** Missing when the record itself had no usable id. */
  id: string | undefined;
  record: unknown;
  error: Error;
}

/** `putMany` or `deleteMany` couldn't do some of it. Everything not listed in `failed` was done, unless it `stopped`. */
export class BulkError extends Error {
  readonly saved: number;
  readonly failed: Failure[];
  /** It gave up because the server refused a whole batch. What came after that wasn't tried. */
  readonly stopped: boolean;
  constructor(saved: number, failed: Failure[], stopped = false) {
    const first = failed[0];
    super(`${failed.length} failed and ${saved} worked${stopped ? ', then it stopped because a whole batch had failed' : ''}. The first failure, ${first?.id === undefined ? 'without an id' : `id ${first.id}`}: ${first?.error.message}`);
    this.name = 'BulkError';
    this.saved = saved;
    this.failed = failed;
    this.stopped = stopped;
  }
}

interface ErrorBody { type?: string; reason?: string }

/** The right class for an `error` object from the server. */
export function serverError(status: number, error: ErrorBody | undefined, request?: string): MicrosearchError {
  const type = error?.type ?? 'unknown';
  const reason = error?.reason ?? `microsearch answered with status ${status}`;
  const Kind = type === 'unsupported_operation_exception' ? UnsupportedError : status === 404 ? NotFoundError : status === 409 ? ConflictError : MicrosearchError;
  return new Kind(status, type, reason, request);
}
