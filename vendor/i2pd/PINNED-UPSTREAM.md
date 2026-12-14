# Pinned i2pd source

- Upstream: https://github.com/PurpleI2P/i2pd
- Version: 3.0.0
- Commit: `137dde2f433b2142eec7a2307608d7d082be086f`
- License: BSD-3-Clause (`LICENSE`)
- `git archive --format=tar` SHA-256: `df71a35e0064cb4d064b92ad4f8a2076aead3dc86f2df93ae7d3f957dd04ec14`

Verification:

```sh
git clone --depth 1 --branch 3.0.0 https://github.com/PurpleI2P/i2pd.git
git -C i2pd archive --format=tar 137dde2f433b2142eec7a2307608d7d082be086f | sha256sum
```
