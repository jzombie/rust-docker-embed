//! Runner endpoint mapping.
//!
//! - The mapping types, `-p`/`--listen` parsing, socket
//!   binding, and child proxying live in
//!   `docker_embed_shared::endpoints` (pure `std`) and are
//!   re-exported here, so service crates depend on the
//!   core directly with no clap or networking stack.
//! - Binaries add the clap surface (`EndpointArgs`,
//!   feature `net-cli`) by flattening it into their own
//!   parser next to their specific flags; clap only lexes,
//!   the shared parsers validate the values.
//!
//! Enable the core with the facade's `net` feature, the
//! clap surface with `net-cli`.

pub use docker_embed_shared::endpoints::*;

#[cfg(feature = "net-cli")]
use docker_embed_extras::clap;

/// Runner endpoint flags (`-p`/`--publish`/`--listen`),
/// the shared interface every serving binary presents.
#[cfg(feature = "net-cli")]
#[derive(Clone, Debug, clap::Parser)]
pub struct EndpointArgs {
    /// Publish a runner port to a logical endpoint:
    /// `-p [host:]outer:inner` (bare outer binds loopback;
    /// outer `0` is ephemeral; spell `0.0.0.0:outer:inner`
    /// for all interfaces)
    #[arg(
        short = 'p',
        long = "publish",
        value_name = "[HOST:]OUTER:INNER",
        value_parser = EndpointMapping::parse_publish
    )]
    pub publish: Vec<EndpointMapping>,

    /// Expose a logical port on an interface:
    /// `--listen [host:]port` (bare port binds loopback)
    #[arg(
        long = "listen",
        value_name = "[HOST:]PORT",
        value_parser = EndpointMapping::parse_listen
    )]
    pub listen: Vec<EndpointMapping>,
}

#[cfg(feature = "net-cli")]
impl EndpointArgs {
    /// Declared mappings, `-p` entries first.
    pub fn mappings(&self) -> Vec<EndpointMapping> {
        self.publish.iter().chain(&self.listen).cloned().collect()
    }

    /// Validate the declared mappings against what this
    /// binary exposes, then bind them all. With no flags
    /// declared, binds the single `--listen <default>`
    /// mapping when `default` is `Some` (binaries whose
    /// default was a host-side `--host`/`--port` pair), or
    /// nothing when it is `None` (the server keeps its own
    /// default bind, as the Python example's child does).
    pub fn bind_exposed(
        &self,
        exposed: &[ExposedEndpoint],
        default: Option<std::net::SocketAddr>,
    ) -> Result<BoundEndpoints, String> {
        let mut mappings = self.mappings();
        if mappings.is_empty()
            && let Some(default) = default
        {
            mappings.push(EndpointMapping::listen(default));
        }
        validate_exposed(&mappings, exposed)?;
        bind_mappings(&mappings)
    }
}

#[cfg(all(test, feature = "net-cli"))]
mod tests {
    use super::*;
    use docker_embed_extras::clap::Parser;
    use std::net::SocketAddr;

    #[test]
    fn endpoint_args_lex_through_clap_and_flatten() {
        let args = EndpointArgs::try_parse_from([
            "prog",
            "-p8080:5000",
            "--publish=0:web",
            "--listen=127.0.0.1:9000",
            "-p",
            "5000",
        ])
        .expect("parse endpoint flags");
        let mappings = args.mappings();
        assert_eq!(mappings.len(), 4);
        assert_eq!(mappings[0].outer, SocketAddr::from(([127, 0, 0, 1], 8080)));
        assert_eq!(mappings[1].outer, SocketAddr::from(([127, 0, 0, 1], 0)));
        assert_eq!(mappings[3].outer, SocketAddr::from(([127, 0, 0, 1], 9000)));
        // Bare `-p 5000`: ephemeral loopback outer.
        assert_eq!(mappings[2].outer, SocketAddr::from(([127, 0, 0, 1], 0)));
        assert_eq!(mappings[2].inner, EndpointRef::Port(5000));

        // Flattened into a binary's own parser, alongside
        // binary-specific flags.
        #[derive(clap::Parser)]
        struct Dummy {
            #[command(flatten)]
            endpoints: EndpointArgs,
            #[arg(long, default_value_t = 1)]
            dev_port: u16,
        }
        let dummy =
            Dummy::try_parse_from(["prog", "-p", "0:web", "--dev-port", "7"]).expect("parse dummy");
        assert_eq!(dummy.dev_port, 7);
        assert_eq!(dummy.endpoints.mappings().len(), 1);

        let none = EndpointArgs::try_parse_from(["prog"]).expect("parse no flags");
        assert!(none.mappings().is_empty());
    }

    #[test]
    fn bind_exposed_validates_inner_and_binds_every_publish() {
        let web = [ExposedEndpoint::named(5000, "web")];

        // Unknown inner rejected before anything binds.
        let stray = EndpointArgs::try_parse_from(["prog", "-p", "0:9999"]).expect("parse stray");
        let err = stray
            .bind_exposed(&web, None)
            .err()
            .expect("unknown inner must fail");
        assert!(err.contains("9999"), "error names the inner: {err}");

        // Both spellings of the exposed endpoint bind, each
        // publish to the same inner gets its own socket.
        let args =
            EndpointArgs::try_parse_from(["prog", "-p", "0:web", "-p", "0:5000"]).expect("parse");
        let bound = args.bind_exposed(&web, None).expect("bind exposed");
        assert_eq!(bound.endpoints().len(), 2);
        for endpoint in bound.endpoints() {
            assert_ne!(endpoint.addr().port(), 0, "ephemeral outer resolved");
        }

        // No flags plus a default binds the default once.
        let none = EndpointArgs::try_parse_from(["prog"]).expect("parse no flags");
        let default = SocketAddr::from(([127, 0, 0, 1], 3000));
        let web3000 = [ExposedEndpoint::named(3000, "web")];
        let bound = none
            .bind_exposed(&web3000, Some(default))
            .expect("bind default");
        assert_eq!(bound.addr(), Some(default));

        // No flags and no default binds nothing.
        let bound = none.bind_exposed(&web, None).expect("bind nothing");
        assert!(bound.is_empty());
    }
}
