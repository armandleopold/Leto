use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4, UdpSocket},
    sync::{Mutex, RwLock},
};

use uuid::Uuid;

use crate::{
    App, AppId, ServerState, ServerVersion,
    error::Error,
    http::{
        ClientIdentifier, ClientInfo, ClientSecret, DEFAULT_UNIQUE_ID, ServerIdentifier,
        app_list::{AppListEndpoint, AppListRequest, AppListResponse},
        box_art::{AppBoxArtEndpoint, AppBoxArtRequest},
        cancel::{CancelEndpoint, CancelRequest},
        client::blocking_client::RequestClient,
        launch::{ClientStreamRequest, LaunchEndpoint},
        pair::{
            Invited, PairEndpoint, PairPin, PairRequest, PairingCryptoBackend,
            client::{ClientPairing, ClientPairingOutput},
            phase2::PairPhase2Request,
        },
        resume::ResumeEndpoint,
        server_info::{
            ApolloPermissions, ServerInfoEndpoint, ServerInfoRequest, ServerInfoResponse,
        },
        unpair::{UnpairEndpoint, UnpairRequest},
    },
    mac::MacAddress,
    stream::{
        AesIv, AesKey, MoonlightStreamConfig, MoonlightStreamSettings, SunshineEncryption,
        video::ServerCodecModeSupport,
    },
};

pub fn broadcast_magic_packet(mac: MacAddress) -> Result<(), io::Error> {
    let mut magic_packet = [0u8; 6 * 17];

    magic_packet[0..6].copy_from_slice(&[255, 255, 255, 255, 255, 255]);
    for i in 1..17 {
        magic_packet[(i * 6)..((i + 1) * 6)].copy_from_slice(&mac.to_bytes());
    }

    let broadcast = SocketAddrV4::new(Ipv4Addr::new(255, 255, 255, 255), 9);

    let socket = UdpSocket::bind("0.0.0.0:0")?;

    socket.set_broadcast(true)?;
    socket.send_to(&magic_packet, broadcast)?;

    Ok(())
}

pub struct MoonlightHost<Client> {
    client_unique_id: String,
    client: Mutex<Client>,
    address: String,
    http_port: u16,
    cache: RwLock<Cache>,
}

#[derive(Debug, Default)]
struct Cache {
    authenticated: Option<Authenticated>,
    server_info: Option<ServerInfoResponse>,
    app_list: Option<AppListResponse>,
}

#[derive(Debug)]
struct Authenticated {
    client_identifier: ClientIdentifier,
    client_secret: ClientSecret,
    server_identifier: ServerIdentifier,
}

/// TODO: some docs
impl<Client> MoonlightHost<Client>
where
    Client: RequestClient,
{
    pub fn new(address: String, http_port: u16, unique_id: Option<String>) -> Result<Self, Error> {
        Ok(Self {
            client: Mutex::new(Client::with_defaults()?),
            client_unique_id: unique_id.unwrap_or_else(|| DEFAULT_UNIQUE_ID.to_string()),
            address,
            http_port,
            cache: Default::default(),
        })
    }

    pub fn address(&self) -> &str {
        &self.address
    }
    pub fn http_port(&self) -> u16 {
        self.http_port
    }

    pub fn http_address(&self) -> String {
        format!("{}:{}", self.address, self.http_port)
    }

    pub fn update(self: &MoonlightHost<Client>) -> Result<(), Error> {
        let mut cache_lock = self.cache.write()?;
        let client = self.client.lock()?;

        let client_info = ClientInfo {
            unique_id: self.client_unique_id.clone(),
            uuid: Uuid::new_v4(),
        };

        let http_address = self.http_address();
        let server_info = client.send_http::<ServerInfoEndpoint>(
            client_info.clone(),
            &http_address,
            &ServerInfoRequest {},
        )?;

        let https_port = server_info.https_port;
        cache_lock.server_info = Some(server_info);

        if cache_lock.authenticated.is_some() {
            let https_address = Self::build_https_address(&self.address, https_port);

            let server_info_secure = client.send_https::<ServerInfoEndpoint>(
                client_info.clone(),
                &https_address,
                &ServerInfoRequest {},
            )?;

            cache_lock.server_info = Some(server_info_secure);

            let app_list = client.send_https::<AppListEndpoint>(
                client_info.clone(),
                &https_address,
                &AppListRequest {},
            )?;

            cache_lock.app_list = Some(app_list);
        } else {
            cache_lock.app_list = None;
        }

        drop(cache_lock);
        drop(client);

        Ok(())
    }

    fn server_info<R>(&self, f: impl FnOnce(&ServerInfoResponse) -> R) -> Result<R, Error> {
        let cache = self.cache.read()?;

        if let Some(server_info) = &cache.server_info {
            Ok(f(server_info))
        } else {
            drop(cache);

            self.update()?;
            let response = self.cache.read()?;
            let Some(server_info) = &response.server_info else {
                unreachable!()
            };

            Ok(f(server_info))
        }
    }

    pub fn https_port(&self) -> Result<u16, Error> {
        self.server_info(|info| info.https_port)
    }

    fn build_https_address(address: &str, https_port: u16) -> String {
        format!("{address}:{https_port}")
    }
    pub fn https_address(&self) -> Result<String, Error> {
        let https_port = self.https_port()?;
        Ok(Self::build_https_address(&self.address, https_port))
    }
    pub fn external_port(&self) -> Result<Option<u16>, Error> {
        self.server_info(|info| info.external_port)
    }

    /// Leto: whether the host says it is Leto's own. Before pairing this
    /// proves nothing: nothing secret is given to a host on its word.
    pub fn is_leto(&self) -> Result<bool, Error> {
        self.server_info(|info| info.leto_pairing)
    }

    /// Leto: whether the host is Leto's own and shares its clipboard with
    /// every paired device, on Apollo's `/actions/clipboard`.
    pub fn shares_clipboard(&self) -> Result<bool, Error> {
        self.server_info(|info| info.leto_clipboard)
    }

    /// Leto: whether the host is Leto's own and changes the bit rate of a
    /// stream while it plays.
    pub fn changes_bitrate(&self) -> Result<bool, Error> {
        self.server_info(|info| info.leto_bitrate)
    }

    /// Leto: whether the host is Leto's own and sends a colour for every
    /// pixel to a client that asks.
    pub fn sends_full_colour(&self) -> Result<bool, Error> {
        self.server_info(|info| info.leto_full_colour)
    }

    /// Leto: whether the host is Leto's own and has just ended the stream of
    /// this client because it did nothing for too long.
    pub fn ended_idle(&self) -> Result<bool, Error> {
        self.server_info(|info| info.leto_idle)
    }

    pub fn host_name(&self) -> Result<String, Error> {
        self.server_info(|info| info.host_name.clone())
    }
    pub fn version(&self) -> Result<ServerVersion, Error> {
        self.server_info(|info| info.app_version)
    }

    pub fn gfe_version(&self) -> Result<String, Error> {
        self.server_info(|info| info.gfe_version.clone())
    }
    pub fn unique_id(&self) -> Result<Uuid, Error> {
        self.server_info(|info| info.unique_id)
    }

    /// Returns None if unpaired
    pub fn mac(&self) -> Result<Option<MacAddress>, Error> {
        self.server_info(|info| info.mac)
    }
    pub fn local_ip(&self) -> Result<Ipv4Addr, Error> {
        self.server_info(|info| info.local_ip)
    }

    pub fn current_game(&self) -> Result<u32, Error> {
        self.server_info(|info| info.current_game)
    }

    pub fn state(&self) -> Result<ServerState, Error> {
        self.server_info(|info| info.state)
    }

    pub fn max_luma_pixels_hevc(&self) -> Result<u32, Error> {
        self.server_info(|info| info.max_luma_pixels_hevc)
    }

    pub fn server_codec_mode_support(&self) -> Result<ServerCodecModeSupport, Error> {
        self.server_info(|info| info.server_codec_mode_support)
    }

    pub fn set_identity(
        &self,
        client_identifier: ClientIdentifier,
        client_secret: ClientSecret,
        server_identifier: ServerIdentifier,
    ) -> Result<(), Error> {
        let client = Client::with_certificates(
            &client_secret.to_pem(),
            &client_identifier.to_pem(),
            &server_identifier.to_pem(),
        )?;

        {
            let mut client_lock = self.client.lock()?;
            *client_lock = client;

            let mut cache = self.cache.write()?;

            cache.authenticated = Some(Authenticated {
                client_identifier,
                client_secret,
                server_identifier,
            });

            drop(client_lock);
        }

        self.update()?;

        Ok(())
    }
    pub fn identity(&self) -> Option<(ClientIdentifier, ClientSecret, ServerIdentifier)> {
        let cache = self.cache.read().ok()?;

        cache.authenticated.as_ref().map(|authenticated| {
            (
                authenticated.client_identifier.clone(),
                authenticated.client_secret.clone(),
                authenticated.server_identifier.clone(),
            )
        })
    }

    pub fn is_paired(&self) -> Result<bool, Error> {
        let cache = self.cache.read()?;
        Ok(cache.authenticated.is_some())
    }
    fn check_paired(&self) -> Result<(), Error> {
        if self.is_paired()? {
            Ok(())
        } else {
            Err(Error::Unauthenticated)
        }
    }

    pub fn pair<Crypto>(
        &self,
        client_identifier: &ClientIdentifier,
        client_secret: &ClientSecret,
        device_name: String,
        pin: PairPin,
        invited: Option<&Invited<'_>>,
        crypto_provider: Crypto,
    ) -> Result<(), Error>
    where
        Crypto: PairingCryptoBackend,
    {
        let http_address = self.http_address();
        let server_version = self.version()?;
        let https_address = self.https_address()?;

        let client_info = ClientInfo {
            unique_id: self.client_unique_id.clone(),
            uuid: Uuid::new_v4(),
        };

        let mut client = Client::with_defaults_long_timeout()?;

        // Leto: Sunshine and Apollo keep a pairing that never got its PIN,
        // under the unique id every Moonlight client shares, and a later
        // pairing then goes on with the certificate of that earlier one, so
        // its last step is refused. A step out of order makes them drop it;
        // with nothing to drop they answer that the id is unknown.
        // Leto's own host keeps none, and with an invitation that turns out
        // to be over, the device that waits there for its PIN goes on.
        let by_leto = self.is_leto()?;
        if !(by_leto && invited.is_some()) {
            let _ = client.send_http::<PairEndpoint>(
                client_info.clone(),
                &http_address,
                &PairRequest::Phase2(PairPhase2Request {
                    device_name: device_name.clone(),
                    encrypted_challenge: vec![0; 16],
                }),
            );
        }

        let mut pairing = ClientPairing::new(
            client_identifier.clone(),
            client_secret.clone(),
            server_version,
            device_name,
            pin,
            crypto_provider,
        )?;
        // Leto: invited by the host, nobody is asked for the PIN.
        if let Some(invited) = invited {
            pairing.be_invited(invited, by_leto)?;
        }

        match self.pair_impl(
            &http_address,
            &https_address,
            client_identifier,
            client_secret,
            client_info.clone(),
            &mut pairing,
            &mut client,
        ) {
            Ok(()) => {}
            Err(err) => {
                // Try to unpair
                let _ = client.send_http::<UnpairEndpoint>(
                    client_info,
                    &http_address,
                    &UnpairRequest {},
                );

                return Err(err);
            }
        }

        // Replace client
        {
            let mut client_lock = self.client.lock()?;
            *client_lock = client;
        }

        // Update our info
        self.update()?;

        Ok(())
    }
    fn pair_impl<Crypto>(
        &self,
        http_address: &str,
        https_address: &str,
        client_identifier: &ClientIdentifier,
        client_secret: &ClientSecret,
        client_info: ClientInfo,
        pairing: &mut ClientPairing<Crypto>,
        client: &mut Client,
    ) -> Result<(), Error>
    where
        Crypto: PairingCryptoBackend,
    {
        let mut server_identifier = None;

        loop {
            match pairing.poll_output()? {
                ClientPairingOutput::SendHttpPairRequest(request) => {
                    let response = client.send_http::<PairEndpoint>(
                        client_info.clone(),
                        http_address,
                        &request,
                    )?;

                    pairing.handle_response(response)?;
                }
                ClientPairingOutput::SetServerIdentifier(new_server_identifier) => {
                    *client = Client::with_certificates(
                        &client_secret.to_pem(),
                        &client_identifier.to_pem(),
                        &new_server_identifier.to_pem(),
                    )?;

                    server_identifier = Some(new_server_identifier);
                }
                ClientPairingOutput::SendHttpsPairRequest(request) => {
                    assert!(
                        server_identifier.is_some(),
                        "ClientPairing didn't set ServerIdentifier but tried to make a https request"
                    );

                    let response = client.send_https::<PairEndpoint>(
                        client_info.clone(),
                        https_address,
                        &request,
                    )?;

                    pairing.handle_response(response)?;
                }
                ClientPairingOutput::Success => {
                    {
                        let mut cache_lock = self.cache.write()?;
                        cache_lock.authenticated = Some(Authenticated {
                            client_identifier: client_identifier.clone(),
                            client_secret: client_secret.clone(),
                            server_identifier: server_identifier
                                .take()
                                .expect("PairingClient didn't set a server identifier"),
                        });
                    }

                    return Ok(());
                }
            };
        }
    }

    pub fn unpair(&self) -> Result<(), Error> {
        self.check_paired()?;

        let https_address = self.https_address()?;
        let client_info = ClientInfo {
            unique_id: self.client_unique_id.clone(),
            uuid: Uuid::new_v4(),
        };

        {
            let mut client = self.client.lock()?;

            client.send_https::<UnpairEndpoint>(client_info, &https_address, &UnpairRequest {})?;

            let new_client = Client::with_defaults()?;
            *client = new_client;
        }

        Ok(())
    }

    pub fn apollo_permissions(&self) -> Result<Option<ApolloPermissions>, Error> {
        self.check_paired()?;

        self.server_info(|info| info.apollo_permissions.clone())
    }

    pub fn app_list(&self) -> Result<Vec<App>, Error> {
        let cache = self.cache.read()?;

        if cache.authenticated.is_none() {
            return Err(Error::Unauthenticated);
        }

        if let Some(app_list) = &cache.app_list {
            Ok(app_list.apps.clone())
        } else {
            drop(cache);

            self.update()?;
            let cache = self.cache.read()?;
            let Some(app_list) = &cache.app_list else {
                unreachable!()
            };

            Ok(app_list.apps.clone())
        }
    }

    pub fn request_app_image(&self, app_id: AppId) -> Result<Vec<u8>, Error> {
        self.check_paired()?;

        let https_address = self.https_address()?;

        let client_info = ClientInfo {
            unique_id: self.client_unique_id.clone(),
            uuid: Uuid::new_v4(),
        };

        let client = { self.client.lock()?.clone() };
        let response = client.send_https_with_bytes::<AppBoxArtEndpoint>(
            client_info,
            &https_address,
            &AppBoxArtRequest {
                app_id,
                asset_type: 2,
                asset_idx: 0,
            },
        )?;

        Ok(response)
    }

    /// Starts a stream.
    /// The returned [MoonlightStreamConfig] must be passed into a stream implementation.
    ///
    /// Before starting the stream you should adjust the settings using [MoonlightStreamSettings::adjust_for_server].
    pub fn start_stream(
        &self,
        app_id: AppId,
        settings: &MoonlightStreamSettings,
        aes_key: AesKey,
        aes_iv: AesIv,
        launch_query_parameters: &str,
    ) -> Result<MoonlightStreamConfig, Error> {
        // Clearing cache so we refresh and can see if there's a game -> launch or resume?
        self.update()?;

        self.start_stream_as_known(app_id, settings, aes_key, aes_iv, launch_query_parameters)
    }

    /// Leto: [`Self::start_stream`] without asking the host again what it
    /// runs, for a caller that has just done so with [`Self::update`]: every
    /// request is one more wait between the person's click and the stream.
    pub fn start_stream_as_known(
        &self,
        app_id: AppId,
        settings: &MoonlightStreamSettings,
        aes_key: AesKey,
        aes_iv: AesIv,
        launch_query_parameters: &str,
    ) -> Result<MoonlightStreamConfig, Error> {
        let address = self.address.clone();
        let https_address = self.https_address()?;

        let current_game = self.current_game()?;

        let request = ClientStreamRequest {
            app_id,
            mode_width: settings.width,
            mode_height: settings.height,
            mode_fps: settings.fps,
            hdr: settings.hdr,
            sops: settings.sops,
            surround_audio_info: settings.audio_config,
            local_audio_play_mode: settings.local_audio_play_mode,
            gamepads_attached_mask: settings.gamepads_attached.bits() as i32,
            gamepads_persist_after_disconnect: settings.gamepads_persist_after_disconnect,
            ri_key: aes_key,
            ri_key_id: aes_iv,
            core_version: None,
            additional_query_parameters: launch_query_parameters.to_string(),
        };

        let client_info = ClientInfo {
            unique_id: self.client_unique_id.clone(),
            uuid: Uuid::new_v4(),
        };

        let rtsp_session_url = {
            let client = self.client.lock()?;

            if current_game == 0 {
                let launch_response =
                    client.send_https::<LaunchEndpoint>(client_info, &https_address, &request)?;

                launch_response.rtsp_session_url
            } else {
                let resume_response =
                    client.send_https::<ResumeEndpoint>(client_info, &https_address, &request)?;

                resume_response.rtsp_session_url
            }
        };

        let app_version = self.version()?;
        let server_codec_mode_support = self.server_codec_mode_support()?;
        let gfe_version = self.gfe_version()?.to_owned();
        let apollo_permissions = self.apollo_permissions()?;
        let foundation_enable_mic = settings.enable_mic && app_version.is_foundation();

        Ok(MoonlightStreamConfig {
            address,
            gfe_version: Some(gfe_version),
            server_codec_mode_support,
            rtsp_session_url,
            encryption: SunshineEncryption { aes_key, aes_iv },
            version: app_version,
            apollo_permissions,
            foundation_enable_mic,
        })
    }

    pub fn cancel(&mut self) -> Result<bool, Error> {
        self.check_paired()?;

        let https_hostport = self.https_address()?;

        let client_info = ClientInfo {
            unique_id: self.client_unique_id.clone(),
            uuid: Uuid::new_v4(),
        };

        let response = {
            let client = self.client.lock()?;

            client.send_https::<CancelEndpoint>(client_info, &https_hostport, &CancelRequest {})?
        };

        if !response.cancelled {
            return Ok(false);
        }

        self.update()?;

        let current_game = self.current_game()?;
        if current_game != 0 {
            // We're not the device that opened this session
            return Ok(false);
        }

        Ok(response.cancelled)
    }
}
