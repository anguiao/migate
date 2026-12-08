//! Read published source devices through the real Matter attribute handler.

use super::{Context, read_bytes, report_value};
use crate::{
    app::App,
    matter::{PublishedEntry, model, storage::StoreAdapter},
    storage::Store,
};
use rs_matter::{
    MATTER_PORT, Matter,
    crypto::default_crypto,
    dm::{
        AsyncHandler, InvokeReplyInstance, Metadata,
        clusters::decl::{
            bridged_device_basic_information::AttributeId as BridgedAttribute,
            color_control::AttributeId as ColorAttribute,
        },
        devices::test::{DAC_PRIVKEY, TEST_DEV_ATT, TEST_DEV_COMM, TEST_DEV_DET},
    },
    error::ErrorCode,
    im::{InteractionModel, InteractionModelState},
    tlv::{TLVElement, TLVTag, TLVWrite},
    transport::MatterBuffers,
    utils::storage::WriteBuf,
};
use std::{future::Future, pin::Pin, rc::Rc};

/// Retain the publication inputs while each operation owns its Matter instance.
struct PublishedModel {
    entries: Vec<PublishedEntry>,
    app: Rc<App>,
}

impl PublishedModel {
    fn new(entries: Vec<PublishedEntry>, app: Rc<App>) -> Self {
        Self { entries, app }
    }

    fn bind<'a>(&self, matter: &'a Matter<'a>) -> model::Model<'a> {
        let entries = self
            .entries
            .iter()
            .map(|entry| PublishedEntry {
                device: entry.device.clone(),
                identity: entry.identity.clone(),
            })
            .collect();
        model::handler_from(matter, entries, rand::rng(), self.app.clone())
    }

    fn access<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&rs_matter::dm::Node<'_>) -> R,
    {
        let matter = Matter::new(&TEST_DEV_DET, TEST_DEV_COMM, &TEST_DEV_ATT, MATTER_PORT);
        self.bind(&matter).access(f)
    }
}

pub(crate) struct PublishedLightModel {
    handler: PublishedModel,
    store: Store,
    children: std::collections::BTreeMap<u16, u16>,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct LightAttributes {
    pub(crate) minimum_mireds: u16,
    pub(crate) maximum_mireds: u16,
    pub(crate) current_mireds: Option<u16>,
    pub(crate) configuration_version: u32,
}

impl PublishedLightModel {
    pub(crate) fn new(app: &Rc<App>, store: &Store) -> Self {
        let entries = app.matter_configuration().entries;
        let children = entries
            .iter()
            .map(|entry| {
                let children = entry
                    .identity
                    .functions
                    .iter()
                    .filter(|function| {
                        entry
                            .device
                            .function(&function.id)
                            .is_some_and(|device| device.description().kind.is_light())
                    })
                    .collect::<Vec<_>>();
                assert_eq!(children.len(), 1);
                (entry.identity.endpoint, children[0].endpoint)
            })
            .collect();
        Self {
            handler: PublishedModel::new(entries, app.clone()),
            store: store.clone(),
            children,
        }
    }

    pub(crate) fn read(
        &self,
        endpoint: u16,
    ) -> Pin<Box<dyn Future<Output = LightAttributes> + '_>> {
        Box::pin(self.read_attributes(endpoint))
    }

    async fn read_attributes(&self, endpoint: u16) -> LightAttributes {
        let identity = self.store.load_identity().unwrap();
        let info = model::basic_info(&identity);
        let matter = Matter::new(&info, TEST_DEV_COMM, &TEST_DEV_ATT, MATTER_PORT);
        let buffers: MatterBuffers = MatterBuffers::new();
        let state: InteractionModelState = InteractionModelState::new();
        let crypto = default_crypto(rand::rng(), DAC_PRIVKEY);
        let kv = matter.kv(StoreAdapter::new(self.store.matter()));
        let handler = self.handler.bind(&matter);
        let im = InteractionModel::new(&matter, &crypto, &buffers, &handler, &kv, &state);
        let child = self.children[&endpoint];
        let mut values = Vec::new();
        for (cluster, attribute) in [
            (0x300, ColorAttribute::ColorTempPhysicalMinMireds as u32),
            (0x300, ColorAttribute::ColorTempPhysicalMaxMireds as u32),
            (0x39, BridgedAttribute::ConfigurationVersion as u32),
        ] {
            values.push(
                read_bytes(
                    &handler,
                    &Context::at(
                        &im,
                        if cluster == 0x39 { endpoint } else { child },
                        cluster,
                        attribute,
                    ),
                )
                .await
                .unwrap_or_else(|error| {
                    panic!("reading {endpoint}/{cluster:#x}/{attribute:#x}: {error}")
                }),
            );
        }
        let current_mireds = match read_bytes(
            &handler,
            &Context::at(
                &im,
                child,
                0x300,
                ColorAttribute::ColorTemperatureMireds as u32,
            ),
        )
        .await
        {
            Ok(value) => Some(report_value(&value).u16().unwrap()),
            Err(error) => {
                assert_eq!(
                    error.code(),
                    ErrorCode::Failure,
                    "unknown color temperature"
                );
                None
            }
        };
        LightAttributes {
            minimum_mireds: report_value(&values[0]).u16().unwrap(),
            maximum_mireds: report_value(&values[1]).u16().unwrap(),
            current_mireds,
            configuration_version: report_value(&values[2]).u32().unwrap(),
        }
    }
}

/// Exercise source-backed relay endpoints through the real Matter handler.
pub(crate) struct PublishedRelayModel {
    handler: PublishedModel,
    store: Store,
}

pub(crate) fn persisted_root_version(store: &Store) -> u32 {
    super::super::load_basic_info(&mut StoreAdapter::new(store.matter())).configuration_version
}

impl PublishedRelayModel {
    pub(crate) fn new(app: &Rc<App>, store: &Store) -> Self {
        Self {
            handler: PublishedModel::new(app.matter_configuration().entries, app.clone()),
            store: store.clone(),
        }
    }

    pub(crate) fn check_topology(&self, endpoints: &[u16]) {
        self.handler.access(|node| {
            assert_eq!(
                node.endpoints
                    .iter()
                    .filter(|endpoint| endpoint.id > 1)
                    .map(|endpoint| endpoint.id)
                    .collect::<Vec<_>>(),
                endpoints
            );
            for id in endpoints {
                let endpoint = node.endpoint(*id).unwrap();
                assert!(
                    endpoint
                        .device_types
                        .iter()
                        .any(|kind| kind.dtype == 0x0103)
                );
                assert!(
                    endpoint
                        .device_types
                        .iter()
                        .any(|kind| kind.dtype == 0x0013)
                );
                for cluster in [0x1d, 0x1e, 0x39, 6] {
                    assert!(endpoint.cluster(cluster).is_some());
                }
                assert!(endpoint.client_clusters.contains(&6));
            }
        });
    }

    pub(crate) fn check_relay_type(&self, id: u16, light: bool) {
        self.handler.access(|node| {
            let endpoint = node.endpoint(id).unwrap();
            let types = endpoint
                .device_types
                .iter()
                .map(|kind| kind.dtype)
                .collect::<Vec<_>>();
            assert_eq!(types, [if light { 0x0100 } else { 0x0103 }, 0x0013]);
            assert!(types.contains(&0x0013));
            assert_eq!(types.contains(&0x0100), light);
            assert_eq!(types.contains(&0x0103), !light);
            assert!(endpoint.cluster(6).is_some());
            assert_eq!(endpoint.cluster(0x1e).is_some(), !light);
            assert_eq!(endpoint.client_clusters.contains(&6), !light);
            assert!(endpoint.cluster(8).is_none());
            assert!(endpoint.cluster(0x300).is_none());
        });
    }

    pub(crate) fn check_outlet_topology(&self, parent: u16, children: &[u16]) {
        self.handler.access(|node| {
            assert_eq!(
                node.endpoints.iter().filter(|entry| entry.id > 1).count(),
                children.len() + 1
            );
            assert!(
                node.endpoint(parent)
                    .unwrap()
                    .device_types
                    .iter()
                    .any(|kind| kind.dtype == 0x0013)
            );
            for id in children {
                let endpoint = node.endpoint(*id).unwrap();
                assert!(
                    endpoint
                        .device_types
                        .iter()
                        .any(|kind| kind.dtype == 0x010a)
                );
                assert!(endpoint.cluster(6).is_some());
            }
        });
    }

    async fn read(
        &self,
        endpoint: u16,
        cluster: u32,
        attribute: u32,
    ) -> Result<Vec<u8>, rs_matter::error::Error> {
        let identity = self.store.load_identity().unwrap();
        let info = model::basic_info(&identity);
        let matter = Matter::new(&info, TEST_DEV_COMM, &TEST_DEV_ATT, MATTER_PORT);
        let buffers: MatterBuffers = MatterBuffers::new();
        let state: InteractionModelState = InteractionModelState::new();
        let crypto = default_crypto(rand::rng(), DAC_PRIVKEY);
        let kv = matter.kv(StoreAdapter::new(self.store.matter()));
        let handler = self.handler.bind(&matter);
        let im = InteractionModel::new(&matter, &crypto, &buffers, &handler, &kv, &state);
        read_bytes(&handler, &Context::at(&im, endpoint, cluster, attribute)).await
    }

    pub(crate) async fn power(&self, endpoint: u16) -> Result<bool, rs_matter::error::Error> {
        let bytes = self.read(endpoint, 6, 0).await?;
        report_value(&bytes).bool().map_err(Into::into)
    }

    pub(crate) async fn parts(&self, endpoint: u16) -> Vec<u16> {
        let bytes = self.read(endpoint, 0x1d, 3).await.unwrap();
        report_value(&bytes)
            .array()
            .unwrap()
            .iter()
            .map(|value| value.unwrap().u16().unwrap())
            .collect()
    }

    pub(crate) async fn device_types(&self, endpoint: u16) -> Vec<u16> {
        let bytes = self.read(endpoint, 0x1d, 0).await.unwrap();
        report_value(&bytes)
            .array()
            .unwrap()
            .iter()
            .map(|value| {
                value
                    .unwrap()
                    .structure()
                    .unwrap()
                    .find_ctx(0)
                    .unwrap()
                    .u16()
                    .unwrap()
            })
            .collect()
    }

    pub(crate) async fn configuration_version(&self, endpoint: u16) -> u32 {
        let bytes = self
            .read(
                endpoint,
                0x39,
                BridgedAttribute::ConfigurationVersion as u32,
            )
            .await
            .unwrap();
        report_value(&bytes).u32().unwrap()
    }

    pub(crate) async fn label(&self, endpoint: u16) -> String {
        let bytes = self
            .read(endpoint, 0x39, BridgedAttribute::NodeLabel as u32)
            .await
            .unwrap();
        report_value(&bytes).utf8().unwrap().to_owned()
    }

    pub(crate) async fn unique_id(&self, endpoint: u16) -> String {
        let bytes = self
            .read(endpoint, 0x39, BridgedAttribute::UniqueID as u32)
            .await
            .unwrap();
        report_value(&bytes).utf8().unwrap().to_owned()
    }

    pub(crate) async fn write_label(
        &self,
        endpoint: u16,
        label: &str,
    ) -> Result<(), rs_matter::error::Error> {
        let identity = self.store.load_identity().unwrap();
        let info = model::basic_info(&identity);
        let matter = Matter::new(&info, TEST_DEV_COMM, &TEST_DEV_ATT, MATTER_PORT);
        let buffers: MatterBuffers = MatterBuffers::new();
        let state: InteractionModelState = InteractionModelState::new();
        let crypto = default_crypto(rand::rng(), DAC_PRIVKEY);
        let kv = matter.kv(StoreAdapter::new(self.store.matter()));
        let handler = self.handler.bind(&matter);
        let im = InteractionModel::new(&matter, &crypto, &buffers, &handler, &kv, &state);
        let mut bytes = [0; 128];
        let mut writer = WriteBuf::new(&mut bytes);
        writer.utf8(&TLVTag::Anonymous, label)?;
        let mut ctx = Context::at(&im, endpoint, 0x39, BridgedAttribute::NodeLabel as u32);
        ctx.data = TLVElement::new(writer.as_slice());
        handler.write(&ctx).await
    }

    pub(crate) async fn invoke(
        &self,
        endpoint: u16,
        command: u32,
    ) -> Result<(), rs_matter::error::Error> {
        let identity = self.store.load_identity().unwrap();
        let info = model::basic_info(&identity);
        let matter = Matter::new(&info, TEST_DEV_COMM, &TEST_DEV_ATT, MATTER_PORT);
        let buffers: MatterBuffers = MatterBuffers::new();
        let state: InteractionModelState = InteractionModelState::new();
        let crypto = default_crypto(rand::rng(), DAC_PRIVKEY);
        let kv = matter.kv(StoreAdapter::new(self.store.matter()));
        let handler = self.handler.bind(&matter);
        let im = InteractionModel::new(&matter, &crypto, &buffers, &handler, &kv, &state);
        let mut ctx = Context::at(&im, endpoint, 6, 0);
        ctx.command.cmd_id = command;
        let mut bytes = [0; 128];
        handler
            .invoke(
                &ctx,
                InvokeReplyInstance::new(&ctx.command, WriteBuf::new(&mut bytes)),
            )
            .await
    }
}

/// Inspect the actual UDP runner through its commissioning session.
pub(crate) async fn running_parts(port: u16) -> Vec<u16> {
    use rs_matter::{
        crypto::test_only_crypto,
        dm::{clusters::decl::descriptor::DescriptorClient, devices::test::TEST_DEV_DET},
        sc::ExchangeInitiator,
        transport::{
            exchange::Exchange,
            network::{Address, NoNetwork},
        },
    };
    let client = Matter::new(&TEST_DEV_DET, TEST_DEV_COMM, &TEST_DEV_ATT, 0);
    let crypto = test_only_crypto();
    let socket = async_io::Async::<std::net::UdpSocket>::bind(
        "[::1]:0".parse::<std::net::SocketAddr>().unwrap(),
    )
    .unwrap();
    let address = Address::Udp(format!("[::1]:{port}").parse().unwrap());
    futures_lite::future::or(
        async {
            client
                .run(&crypto, &socket, &socket, NoNetwork)
                .await
                .unwrap();
            panic!("Matter test client exited")
        },
        async {
            let session = Exchange::establish_pase(&client, &crypto, address, 20_202_021)
                .await
                .unwrap();
            Exchange::initiate_for_session(client.transport(), &crypto, session)
                .unwrap()
                .descriptor()
                .parts_list_read_with(1, |value| {
                    value.unwrap().iter().map(Result::unwrap).collect()
                })
                .await
                .unwrap()
        },
    )
    .await
}
