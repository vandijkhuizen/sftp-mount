# Signeren met Azure Artifact Signing

De workflow `Release` signeert de exe's, de msi en de setup met Azure Artifact Signing
(voorheen Trusted Signing). Zolang de repository-variabele `ARTIFACT_SIGNING_ACCOUNT` leeg is,
slaat hij het signeren over en bouwt hij alleen.

## Eenmalig in Azure

1. Maak een **Artifact Signing-account** aan (resourcegroep naar keuze, regio bijvoorbeeld West Europe, tier Basic).
2. Ken jezelf de rol **Artifact Signing Identity Verifier** toe op het account.
3. Start onder *Identity validations* een **Public**-validatie voor de organisatie (SEVENP).
   Microsoft controleert de bedrijfsgegevens; dat kan enkele dagen duren.
4. Maak na goedkeuring een **certificaatprofiel** van het type *Public Trust*.
5. Maak in Entra ID een **app-registratie** (bijvoorbeeld `github-signing`) en voeg onder
   *Certificates & secrets → Federated credentials* per repository een credential toe:
   - Scenario: *GitHub Actions deploying Azure resources*
   - Organisatie `vandijkhuizen`, repository `sftp-mount` (en een tweede voor `md-view`)
   - Entity type: *Environment*, naam `release`
6. Ken die app-registratie de rol **Artifact Signing Certificate Profile Signer** toe op het certificaatprofiel.

## Eenmalig in GitHub (per repository)

*Settings → Secrets and variables → Actions → Variables*:

| Variabele | Waarde |
|---|---|
| `AZURE_CLIENT_ID` | Application (client) ID van de app-registratie |
| `AZURE_TENANT_ID` | Tenant-ID |
| `AZURE_SUBSCRIPTION_ID` | Abonnement waarin het signing-account staat |
| `ARTIFACT_SIGNING_ENDPOINT` | Endpoint van de regio, bijvoorbeeld `https://weu.codesigning.azure.net/` |
| `ARTIFACT_SIGNING_ACCOUNT` | Naam van het signing-account |
| `ARTIFACT_SIGNING_PROFILE` | Naam van het certificaatprofiel |

Dit zijn geen geheimen: inloggen gaat via OIDC, zonder wachtwoord of sleutel in GitHub.

**Verplicht:** zet onder *Settings → Environments → release* bij *Deployment branches and tags*
de keuze *Selected branches and tags* met alleen de tagregel `v*`. Anders kan een workflow op een willekeurige
branch zich als `release` voordoen en code laten signeren als SEVENP.

**Ook verplicht:** de tagregel kijkt alleen naar de naam. Iedereen met schrijfrechten kan een tag `v9.9.9` op een
niet-gereviewde commit zetten. Doe daarom minstens één van deze twee:
- *Settings → Rules → Rulesets → New tag ruleset*: doel `v*`, regels *Restrict creations*, *Restrict updates* en
  *Restrict deletions*, en alleen beheerders in de *Bypass list*.
- *Required reviewers* én *Prevent self-review* aanzetten op de environment `release`, zodat elke release eerst
  door iemand anders goedgekeurd moet worden.

## Een release maken

1. Verhoog `version` in `Cargo.toml` (alleen `major.minor.patch`, zonder `-rc`) en merge dat naar `main`.
2. `git tag v0.2.0 && git push origin v0.2.0`
3. De workflow maakt een GitHub-release met de msi, de setup en de losse exe's.

## Defender ASR

Een handtekening haalt de ASR-blokkade *"Uw organisatie heeft deze app geblokkeerd"* niet direct weg:
de regel *Block executable files from running unless they meet a prevalence, age, or trusted list criterion*
kijkt naar reputatie. Toestaan op certificaat werkt ook niet blijvend, want Artifact Signing vervangt het
leaf-certificaat elke paar dagen. Zet daarom in Intune (Endpoint security → Attack surface reduction) een
uitzondering voor deze regel op:

```
C:\Program Files\SEVENP\*
```

Daar schrijven alleen beheerders, en de installers zetten de tools precies daar.
