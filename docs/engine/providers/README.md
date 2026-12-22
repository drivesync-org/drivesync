# Providers

## Purpose

Expose external service APIs through provider-specific interfaces that abstract their endpoints, parameters, requests and responses.

Each submodule represents one provider's API.

## Execution and results

A provider's technical interface can involve **long-running network operations**, byte streams and fast local validation or adaptation calls. Each method remains responsible only for the **specific external operation** it represents: it accepts parameters, performs the call and returns a response or a typed error. Provider calls must not block the GTK main loop. The choice of `async`, streaming and workers follows the nature of the I/O; methods are not required to be uniform.

A provider **does not manage jobs**, track synchronization item state, offer global `start`/`pause`/`resume`/`stop`/`status` controls or report application synchronization progress. When the external API returns partial responses, confirmed offsets or ranges, pages, pending remote operations or `Retry-After`, the provider preserves that technical data for its consumer. Coordination, transfer attempts and execution progress belong to the modules that use these functions.

Authentication, permission, network, rate-limit, timeout, expired-session and uncertain-result failures must be distinguishable through each provider's own errors, without persisting credentials or deciding retry policy.

## Submodules

- [Google](google/README.md) — Google Drive API and the associated Google authentication services.
- [Dropbox and OneDrive](cloud/README.md) — both services and the layer they share.
