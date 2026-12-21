import { Route, Routes, Link, useLocation } from "react-router";

import { Space, Breadcrumb, Card, Menu, Button } from "antd";
import type { MenuProps } from "antd";

import ListGlobalDeviceProfiles from "./ListGlobalDeviceProfiles";
import ListVendors from "./ListVendors";
import PageHeader from "../../components/PageHeader";

function DeviceProfilesLayout() {
  const location = useLocation();

  let tab = "global";
  if (location.pathname.endsWith("/vendors")) {
    tab = "vendors";
  }

  const menuItems: MenuProps["items"] = [
    { key: "global", label: <Link to="/device-profiles">Global</Link> },
    { key: "vendors", label: <Link to="/device-profiles/vendors">Vendors</Link> },
  ];

  return (
    <Space orientation="vertical" style={{ width: "100%" }} size="large">
      <PageHeader
        breadcrumbRender={() => <Breadcrumb items={[{ title: "Network Server" }, { title: "Device Profiles" }]} />}
        title="Device profiles"
        extra={
          tab === "vendors"
            ? [
                <a
                  key="add-vendor"
                  href="https://github.com/chirpstack/chirpstack-device-profiles"
                  target="_blank"
                  rel="noreferrer"
                >
                  <Button type="primary">Add vendor</Button>
                </a>,
              ]
            : [
                <Button type="primary" key="add-device-profile">
                  <Link to="/device-profiles/create">Add device profile</Link>
                </Button>,
              ]
        }
      />
      <Card>
        <Menu mode="horizontal" selectedKeys={[tab]} style={{ marginBottom: 24 }} items={menuItems}></Menu>
        <Routes>
          <Route path="/" element={<ListGlobalDeviceProfiles />} />
          <Route path="/vendors" element={<ListVendors />} />
        </Routes>
      </Card>
    </Space>
  );
}

export default DeviceProfilesLayout;
