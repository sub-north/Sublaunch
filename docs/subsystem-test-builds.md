# Subsystem test builds in Sublaunch

Keep **Subsystem a936706** as the known-good fallback. Use a separate Ready card for approved candidates. The Ready feed is local Git, not GitHub or an automatic build trigger.

## Agent: mark an exact candidate Ready

1. Record the full commit ID and its test evidence. Verify the reviewed changes are committed; uncommitted edits are not included. Obtain approval for that exact commit before changing Ready.
2. From the Sublaunch checkout, open PowerShell 7 and run:

   ```powershell
   .\scripts\Publish-SublaunchReady.ps1 -Source 'C:\path\to\Subsystem' -Id 'subsystem' -Commit '<full-40-character-hash>' -DryRun
   ```

3. Once the dry run is clean, repeat without `-DryRun`. Add `-Initialize` to both commands only for approved first-time setup.
4. Report the commit and test evidence. `published-local` means the Ready ref was verified, not that the launcher built or ran it. `unchanged` means it was already Ready. The script refuses rewinds and divergent history; use a new approved forward commit to correct a candidate.

Check what's actually installed with `node .\scripts\vilauncher-agent.mjs status`, or use `--json status` for automation. The Ready card reports the installed, previous, and Ready SHAs separately. `ready-differs` means the Ready commit is not the installed one. An unverified SHA is not guessed from the card name or checkout HEAD. This command is read-only, even while the launcher is open.

## Build or roll back

Open the separate **Ready** card, check the offered commit against the handoff and use **Update & Build**. Wait for the build to finish before selecting **Play**. If it fails or feels worse, select the pinned **Subsystem a936706** card again. The Ready feed never updates the pinned build. The publishing script never rewrites your checkout, pushes online or launches a game.
