# AivonOS COPPA Addendum

## Children's Online Privacy Protection Act Compliance

AivonOS is not designed for children under 13 years of age. This addendum outlines the compliance measures taken to protect children's privacy if the system is deployed in a context where children may interact with it.

## Core Principles

### 1. Age Restriction
- AivonOS is designed for adult users and enterprise deployments
- The system is not certified for COPPA compliance out-of-the-box
- If deployed in a context where children may interact, appropriate restrictions must be enabled

### 2. Data Collection Restrictions
- **No intentional collection**: AivonOS does not collect data from users known to be under 13
- **Audio capture**: arecord-based microphone input is disabled by default for children
- **Voice profiling**: Speaker identification and voice profile creation is opt-in only
- **No tracking**: No persistent tracking cookies or identifiers are stored

### 3. Parental Consent
- If AivonOS is used in a environment where children may access it, 
  parental consent must be obtained before enabling voice features
- Voice capture (`aivond voice girl|guy`, STT) should be disabled until
  parental consent is verified
- The `aivond init` command should include a warning if a child-oriented
  environment is detected

### 4. Data Retention and Deletion
- Any audio recordings are transient and overwritten each session
- Audit journals should be purged if child interaction is detected
- Memory episodes should not include child-identifiable information
- Users can clear all data via `aivond audit` and memory tools

### 5. microphone and Camera
- Microphone input requires explicit user consent (`arecord` based capture)
- Camera access (if added in future) would require separate consent
- Both are opt-in features, default-off for child safety

### 6. Configuration for Child-Safe Mode
Admins can enable child-safe restrictions via config:

```toml
# etc/config.toml
[voice]
# Disable STT and TTS by default for children
tts_enabled = false

# Optional: add warning notice in audit journal
reflect_threshold = 1  # minimal reflection for audit purposes
```

### 7. User Controls
- `aivond voice status` displays current voice configuration
- `aivond voice girl|guy` can be used only with parental consent
- All data can be cleared manually or via reset procedures

## Compliance Status

| Requirement | Status |
|---|---|
| Age restriction (under 13) | Not certified - see warnings above |
| Parental consent mechanism | Configurable via etc/config.toml |
| Data minimization | Transient audio only; user-controlled deletion |
| No persistent profiling | Opt-in only; never auto-assigned |
| Microphone/camera consent | Explicit opt-in required |

## Recommendations for Deployment in Child-Accessible Environments

1. **Disable voice features entirely**: Set `tts_enabled = false` and avoid `aivond jarvis` usage
2. **Enable audit logging**: Monitor for any unintended data collection
3. **Physical supervision**: Ensure an adult is present when the system is active
4. **Network isolation**: AivonOS operates local-first; no cloud data transmission by default
5. **Regular reviews**: Re-evaluate compliance quarterly or when new features are added

## Contact

For questions about COPPA compliance or child-safe deployments, 
review etc/config.toml and the DATA_MINIMIZATION.md document for 
full privacy practices.