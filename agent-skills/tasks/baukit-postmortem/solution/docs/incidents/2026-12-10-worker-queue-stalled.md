# 2026-12-10: invoices stopped rendering

## Summary

`invoice.render` jobs retried at once in a loop from 06:40 UTC, and the worker queue backed up behind them.

## Timeline

- 06:40 UTC: `BaukitWorkerRetryStorm` fires for `orders-worker`.
- 06:55 UTC: `BaukitWorkerQueueOldestAgeHigh` fires.

## Root cause

The retries of `invoice.render` have no delay. The trigger is unknown.
