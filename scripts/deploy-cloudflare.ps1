<#
.SYNOPSIS
    Safe, interactive Cloudflare Workers deployment script for postiz-my.

.DESCRIPTION
    Checks Cloudflare authentication (`wrangler whoami`), creates D1, R2, and
    Queues resources if missing, updates `database_id` in `wrangler.toml`,
    ensures the `MASTER_KEY` secret is configured, applies remote D1 migrations,
    builds the Vite React frontend, and deploys the Rust Wasm Worker.

    DOES NOT run automatically — invoke explicitly when you are ready to deploy.

.EXAMPLE
    .\scripts\deploy-cloudflare.ps1 -DryRun
    .\scripts\deploy-cloudflare.ps1
    .\scripts\deploy-cloudflare.ps1 -Yes
#>

[CmdletBinding()]
param(
    [switch]$DryRun,
    [switch]$Yes,
    [string]$DbName = "postiz-my-db",
    [string]$R2Bucket = "postiz-my-media",
    [string]$R2PreviewBucket = "postiz-my-media-preview",
    [string]$QueueName = "postiz-publish-queue",
    [string]$DlqName = "postiz-publish-dlq"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$WranglerToml = Join-Path $RepoRoot "wrangler.toml"
$FrontendDir = Join-Path $RepoRoot "frontend"

function Write-Step([string]$Msg) {
    Write-Host ""
    Write-Host "==> $Msg" -ForegroundColor Cyan
}

function Write-Warn([string]$Msg) {
    Write-Host "    [WARN] $Msg" -ForegroundColor Yellow
}

function Write-Ok([string]$Msg) {
    Write-Host "    [OK] $Msg" -ForegroundColor Green
}

function Assert-Command([string]$Name, [string]$Hint) {
    if (-not (Get-Command $Name -ErrorAction SilentlyContinue)) {
        throw "Required command '$Name' not found. $Hint"
    }
}

function Confirm-Action([string]$Prompt) {
    if ($Yes) { return $true }
    $reply = Read-Host "$Prompt [y/N]"
    return ($reply -match '^(y|yes)$')
}

function Invoke-StepCommand([string]$FilePath, [string[]]$ArgumentList) {
    $display = "$FilePath $($ArgumentList -join ' ')"
    if ($DryRun) {
        Write-Host "    [DRY-RUN] $display" -ForegroundColor DarkGray
        return
    }
    Write-Host "    $ $display" -ForegroundColor DarkGray
    & $FilePath @ArgumentList
    if ($LASTEXITCODE -ne 0) {
        throw "Command failed with exit code ${LASTEXITCODE}: $display"
    }
}

Push-Location $RepoRoot
try {
    Write-Step "1/8 Checking prerequisites"
    Assert-Command "wrangler" "Install with: npm install -g wrangler"
    Assert-Command "node" "Install Node.js 22+ from https://nodejs.org"
    Assert-Command "npm" "Install Node.js 22+ from https://nodejs.org"
    Assert-Command "cargo" "Install Rust from https://rustup.rs"
    Assert-Command "worker-build" "Install with: cargo install worker-build"

    $targets = & rustup target list --installed 2>&1
    if ($LASTEXITCODE -ne 0 -or ($targets -notcontains "wasm32-unknown-unknown")) {
        throw "Rust target 'wasm32-unknown-unknown' is not installed. Run: rustup target add wasm32-unknown-unknown"
    }
    if (-not (Test-Path $WranglerToml)) {
        throw "wrangler.toml not found at $WranglerToml"
    }
    Write-Ok "All build and CLI prerequisites present."

    Write-Step "2/8 Verifying Cloudflare authentication (wrangler whoami)"
    $whoamiOut = & wrangler whoami 2>&1
    if ($LASTEXITCODE -ne 0) {
        Write-Host $whoamiOut
        throw "Not authenticated with Cloudflare. Run 'wrangler login' first and re-run this script."
    }
    Write-Host ($whoamiOut | Out-String).Trim()
    Write-Ok "Authenticated with Cloudflare."

    Write-Step "3/8 Ensuring D1 database '$DbName' exists"
    $d1ListJson = & wrangler d1 list --json 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to list D1 databases: $d1ListJson"
    }
    $databases = $d1ListJson | ConvertFrom-Json
    $existingDb = $databases | Where-Object { $_.name -eq $DbName } | Select-Object -First 1
    $dbId = $null

    if ($null -ne $existingDb) {
        $dbId = $existingDb.uuid
        Write-Ok "Found existing D1 database '$DbName' (id: $dbId)."
    }
    elseif ($DryRun) {
        Write-Host "    [DRY-RUN] wrangler d1 create $DbName" -ForegroundColor DarkGray
    }
    else {
        Write-Host "    Creating D1 database '$DbName'..."
        $createOut = & wrangler d1 create $DbName 2>&1 | Out-String
        if ($LASTEXITCODE -ne 0) {
            throw "Failed to create D1 database: $createOut"
        }
        if ($createOut -match 'database_id\s*=\s*"([0-9a-fA-F-]+)"') {
            $dbId = $Matches[1]
            Write-Ok "Created D1 database '$DbName' (id: $dbId)."
        }
        else {
            throw "Created D1 database, but could not parse database_id from output:`n$createOut"
        }
    }

    if ($dbId) {
        $tomlContent = Get-Content -Path $WranglerToml -Raw
        if ($tomlContent -match 'REPLACE_WITH_D1_DATABASE_ID') {
            if ($DryRun) {
                Write-Host "    [DRY-RUN] Would update database_id in wrangler.toml to $dbId" -ForegroundColor DarkGray
            }
            else {
                $updated = $tomlContent -replace 'REPLACE_WITH_D1_DATABASE_ID', $dbId
                Set-Content -Path $WranglerToml -Value $updated -NoNewline
                Write-Ok "Updated wrangler.toml with database_id = $dbId."
            }
        }
    }

    Write-Step "4/8 Ensuring R2 buckets exist ('$R2Bucket', '$R2PreviewBucket')"
    foreach ($bucket in @($R2Bucket, $R2PreviewBucket)) {
        $bucketCheck = & wrangler r2 bucket info $bucket 2>&1
        if ($LASTEXITCODE -eq 0) {
            Write-Ok "R2 bucket '$bucket' already exists."
        }
        elseif ($DryRun) {
            Write-Host "    [DRY-RUN] wrangler r2 bucket create $bucket" -ForegroundColor DarkGray
        }
        else {
            Invoke-StepCommand "wrangler" @("r2", "bucket", "create", $bucket)
            Write-Ok "Created R2 bucket '$bucket'."
        }
    }

    Write-Step "5/8 Ensuring Cloudflare Queues exist ('$DlqName', '$QueueName')"
    $queueListOut = & wrangler queues list 2>&1 | Out-String
    if ($LASTEXITCODE -ne 0) {
        Write-Warn "Could not list Cloudflare Queues (Queues requires Workers Paid `$5/mo)."
        Write-Warn "If using Workers Free, comment out [[queues.*]] in wrangler.toml before deploying."
    }
    else {
        foreach ($q in @($DlqName, $QueueName)) {
            if ($queueListOut -match [regex]::Escape($q)) {
                Write-Ok "Queue '$q' already exists."
            }
            elseif ($DryRun) {
                Write-Host "    [DRY-RUN] wrangler queues create $q" -ForegroundColor DarkGray
            }
            else {
                & wrangler queues create $q
                if ($LASTEXITCODE -ne 0) {
                    Write-Warn "Failed to create queue '$q'. Verify Workers Paid plan is enabled."
                }
                else {
                    Write-Ok "Created queue '$q'."
                }
            }
        }
    }

    Write-Step "6/8 Checking MASTER_KEY secret"
    $secretsOut = & wrangler secret list 2>&1 | Out-String
    if ($LASTEXITCODE -eq 0 -and ($secretsOut -match '"MASTER_KEY"')) {
        Write-Ok "MASTER_KEY secret is already configured on Cloudflare."
    }
    elseif ($DryRun) {
        Write-Host "    [DRY-RUN] Would prompt/generate MASTER_KEY and run: wrangler secret put MASTER_KEY" -ForegroundColor DarkGray
    }
    else {
        Write-Warn "MASTER_KEY secret is not yet set on Cloudflare (Worker may not exist yet on first deploy)."
        if (Confirm-Action "Generate a cryptographically secure 32-byte hex MASTER_KEY and upload it now?") {
            $bytes = New-Object byte[] 32
            $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
            $rng.GetBytes($bytes)
            $rng.Dispose()
            $generatedKey = ([System.BitConverter]::ToString($bytes) -replace '-', '').ToLowerInvariant()
            $generatedKey | & wrangler secret put MASTER_KEY
            if ($LASTEXITCODE -ne 0) {
                Write-Warn "Could not upload secret before initial Worker deploy. Run 'wrangler secret put MASTER_KEY' right after deploy."
            }
            else {
                Write-Ok "Uploaded generated MASTER_KEY secret to Cloudflare (save a backup in your password manager if needed)."
            }
        }
        else {
            Write-Warn "Skipping MASTER_KEY upload. Remember to run: wrangler secret put MASTER_KEY"
        }
    }

    Write-Step "7/8 Applying remote D1 migrations & building frontend"
    Invoke-StepCommand "wrangler" @("d1", "migrations", "apply", $DbName, "--remote")

    Push-Location $FrontendDir
    try {
        if (Test-Path (Join-Path $FrontendDir "package-lock.json")) {
            Invoke-StepCommand "npm" @("ci", "--no-audit", "--no-fund")
        }
        else {
            Invoke-StepCommand "npm" @("install", "--no-audit", "--no-fund")
        }
        Invoke-StepCommand "npm" @("run", "build")
    }
    finally {
        Pop-Location
    }
    Write-Ok "Frontend built to frontend/dist."

    Write-Step "8/8 Deploying postiz-my Worker + Static Assets"
    if ($DryRun) {
        Write-Host "    [DRY-RUN] wrangler deploy" -ForegroundColor DarkGray
        Write-Ok "Dry run complete — no remote changes were applied."
        exit 0
    }

    if (-not (Confirm-Action "Ready to deploy postiz-my to Cloudflare production?")) {
        Write-Warn "Deployment cancelled by user."
        exit 0
    }

    Invoke-StepCommand "wrangler" @("deploy")
    Write-Ok "postiz-my deployed successfully!"

    Write-Host ""
    Write-Host "Next steps:" -ForegroundColor Cyan
    Write-Host "  1. Verify MASTER_KEY is set: wrangler secret list (or: wrangler secret put MASTER_KEY)"
    Write-Host "  2. Attach a public custom domain to R2 bucket '$R2Bucket' and set MEDIA_PUBLIC_URL in wrangler.toml"
    Write-Host "  3. Set your production APP_URL in wrangler.toml [vars] and attach your custom domain route"
    Write-Host "  4. Check health endpoint: <APP_URL>/healthz"
}
finally {
    Pop-Location
}
