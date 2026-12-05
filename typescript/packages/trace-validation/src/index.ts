export {
  encodeLine,
  isTraceName,
  type TraceInteger,
  type TraceMap,
  type TraceRecord,
  type TraceValue,
} from './encode.js';
export { TraceError, type TraceErrorKind } from './error.js';
export {
  LamportClock,
  NdjsonFileSink,
  NoopTraceSink,
  selectTraceSink,
  TRACE_DIR_ENV,
  traceSinkFromEnv,
  TraceRun,
  type SelectedTraceSink,
  type TraceSink,
} from './sink.js';
