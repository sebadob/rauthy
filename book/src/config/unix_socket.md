# UNIX Domain Sockets

Rauthy supports listening on a UNIX domain socket. To enable this feature, you will need to specify
the following configurations.

```toml
[server]
# The server address to listen on. Can bind to a specific IP.
# When LISTEN_SCHEME is set to use UNIX sockets, this specifies
# the path to listen on.
#
# default: '0.0.0.0'
# overwritten by: LISTEN_ADDRESS
listen_address = "0.0.0.0"

# The scheme to use locally, valid values:
# http | https | http_https | unix_http | unix_https
# For more details about the UNIX domain socket, check out its
# documentation page.
#
# default: http_https
# overwritten by: LISTEN_SCHEME
scheme = "unix_https"

# Permissions for the UNIX domain socket, only used when 'scheme' is
# 'unix_http' or 'unix_https'. Valid values:
# owner | owner_group | public
# Sets the mode of the socket file and its parent directory. Check out
# the 'Socket Permissions' section below for details.
#
# default: public
# overwritten by: UDS_PERMISSIONS
uds_permissions = "public"

# When rauthy is running behind a reverse proxy, set to true
#
# default: false
# overwritten by: PROXY_MODE
proxy_mode = true
```

> [!WARNING]
> Note that `unix_https` does not make a socket with TLS. When `unix_https` is used, the socket will
> 
> still be plain HTTP!
>
> `unix_https` specifies the scheme to be prepended to `pub_url`, so whether to use`unix_http` and 
> `unix_https` depends on the scheme you are using on the reverse-proxy.

UNIX domain sockets should be used with a reverse proxy. Without such a proxy, Rauthy could not know
the IP address of visitors, and it will see all visitors as `192.0.0.8`, the IPv4 dummy address.
Rate-limits and IP blacklists will apply on all visitors at the same time.

After setting up a reverse proxy, please also remember to set your proxy to send peer IP in
headers (for example, `X-Forwarded-For`), and set `PROXY_MODE` to let Rauthy read the IP. Once
everything is set, check the `/auth/v1/whoami` endpoint to see if your IP address is shown
correctly.

## Socket Permissions

`uds_permissions` controls who may connect to the socket, and protects the socket path from being
replaced by another process while Rauthy is down. It only applies when `scheme` is set to
`unix_http` or `unix_https`.

| Value         | Socket file | Parent directory | Who can connect      |
| ------------- | ----------- | ---------------- | -------------------- |
| `owner`       | `0o600`     | `0o700`          | owner only           |
| `owner_group` | `0o660`     | `0o750`          | owner and group      |
| `public`      | `0o666`     | `0o755`          | everyone (default)   |

Rauthy creates the parent directory if it is missing, and applies both modes on every startup. Only
the owner of the directory gets write permission on it, because write permission on a directory
allows replacing its entries. Without that restriction, any process that can write the directory
could unlink the socket and bind a fake one at the same path while Rauthy is down, and clients
would connect to it instead of Rauthy.

Applying the modes requires ownership of the directory or root privileges. A directory owned by
another user makes the startup fail with a permission error.

The default `public` keeps the socket reachable for everyone, which suits a reverse proxy running
as a different user. Use `owner` or `owner_group` when the proxy runs as the same user or in the
same group as Rauthy. POSIX ACLs remain an option for access rules beyond owner and group.

> [!TIP]
> If you want to listen on a socket that you mount inside a container, you most probably will have 
> issues when you mount a file directly. Like when you `touch rauthy.sock` and then mount that file,
> 
> Rauthy will most probably not be able to bind to it properly because of the container runtime 
> preventing some actions. To fix this, you always want to mount a directory inside the container
> and 
> let Rauthy create the socket inside that directory.