# Google credentials setup

DriveSync does not ship a shared Google OAuth client. Each Google account you
connect uses its own personal credentials, created once in Google Cloud with that
account. This takes about five minutes and is free. The in-app setup guide walks
through the same steps.

## What you need

- The Google account you want to synchronize, signed in to your web browser.
- DriveSync installed and open on the **Add account** screen.

Institutional Google Workspace accounts may block personal OAuth clients. In that
case, ask your administrator.

## 1. Create the personal credentials

1. In DriveSync, read the setup steps, check **I have read the steps** and select
   **Create personal credentials**. Your browser opens Google Auth Platform with
   a Personal project and a Desktop app client already filled in. If it does not
   open, visit <https://console.cloud.google.com/auth/overview/personal>.
2. Make sure the account in the top-right corner of Google Cloud is the one you
   want to synchronize.
3. Accept the Google Cloud terms if asked, then create the project and the
   **Desktop app** client.
4. When the client is created, select **Download JSON** before closing Google's
   dialog. The file is named like `client_secret_….json`.

If the prefilled page is unavailable, open
[Google Auth Platform](https://console.cloud.google.com/auth/overview), create a
project, choose **Personal** (or **External** in test mode with your own address
as a test user), then add a **Desktop app** client under **Clients** and download
its JSON.

## 2. Import the credentials and sign in

1. Back in DriveSync, select **Import credentials** and choose the JSON file.
2. DriveSync checks the file and opens Google sign-in in your browser. Sign in
   with the same account and allow access to Google Drive.
3. Return to DriveSync after allowing access.

## 3. Enable the Google Drive API

1. Select **Open Google Drive API**, or visit
   <https://console.cloud.google.com/apis/library/drive.googleapis.com> with the
   same project selected.
2. Select **Enable**, wait a minute, then return to DriveSync and select
   **I've enabled it — verify**.

## 4. Choose folders

Choose the remote Drive folder. DriveSync suggests `~/DriveSync/<account>` as the
local folder, which gives the fastest change detection; see the
[user guide](USER_GUIDE.md#local-folder-and-change-detection) before choosing
another one.

## Where the credentials are kept

DriveSync stores the imported client and the sign-in tokens only in your
desktop's Secret Service (GNOME Keyring or KWallet), encrypted and tied to the
account. It does not keep a copy of the JSON file, and there is no plain-text
fallback: if the Secret Service is unavailable, the account cannot be connected.
You can delete the downloaded JSON afterwards, or keep it private to reuse the
same credentials on another computer.

Disconnecting an account in DriveSync removes its stored credentials. To revoke
access completely, delete the client in Google Cloud or remove DriveSync under
<https://myaccount.google.com/permissions>.

## Troubleshooting

| Problem | What to do |
| --- | --- |
| **Invalid credentials** when importing | Import the JSON of a **Desktop app** client, not a Web or Service Account key. |
| Google shows **Access blocked** or **app not verified** | Sign in with the account that created the client, or add it as a test user in Google Auth Platform. |
| **Google Drive API is not active yet** | Enable the API in the same project as the client and wait a few minutes. |
| Sign-in page does not open | Copy the address DriveSync shows into your browser. |
| Account asks to sign in again | Tokens of clients in test mode can expire after seven days; sign in again or switch the client to Personal mode. |
