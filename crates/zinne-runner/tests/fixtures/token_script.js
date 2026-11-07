const exp = Number(pm.environment.get("tokenExpiry") || 0);
if (!pm.environment.get("token") || Date.now() >= exp) {
  const basic = CryptoJS.enc.Base64.stringify(
    CryptoJS.enc.Utf8.parse(pm.environment.get("clientId") + ":" + pm.environment.get("clientSecret")));
  // or: const basic = btoa(id + ":" + secret);
  pm.sendRequest({
    url: pm.environment.get("authUrl"),
    method: "POST",
    header: [{ key: "Authorization", value: "Basic " + basic },
             { key: "Content-Type", value: "application/x-www-form-urlencoded" }],
    body: { mode: "urlencoded", urlencoded: [{ key: "grant_type", value: "client_credentials" }] },
  }, (err, res) => {
    if (err) { console.error(err); return; }
    const j = res.json();
    pm.environment.set("token", j.access_token);
    pm.environment.set("tokenExpiry", String(Date.now() + j.expires_in * 1000));
  });
}
