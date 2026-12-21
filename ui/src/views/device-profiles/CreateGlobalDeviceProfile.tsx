import { Link, useNavigate } from "react-router";

import { Space, Breadcrumb, Card } from "antd";

import type {
  CreateDeviceProfileResponse,
  DeviceProfile,
} from "@chirpstack/chirpstack-api-grpc-web/api/device_profile_pb";
import { CreateDeviceProfileRequest } from "@chirpstack/chirpstack-api-grpc-web/api/device_profile_pb";

import DeviceProfileForm from "./DeviceProfileForm";
import { newDeviceProfile } from "./defaults";
import DeviceProfileStore from "../../stores/DeviceProfileStore";
import { useTitle } from "../helpers";
import PageHeader from "../../components/PageHeader";

function CreateGlobalDeviceProfile() {
  const navigate = useNavigate();
  useTitle("Network Server", "Device Profiles", "Add");

  const onFinish = (obj: DeviceProfile) => {
    // An empty tenant id creates a global device profile.
    obj.setTenantId("");

    const req = new CreateDeviceProfileRequest();
    req.setDeviceProfile(obj);

    DeviceProfileStore.create(req, (_resp: CreateDeviceProfileResponse) => {
      void navigate("/device-profiles");
    });
  };

  const deviceProfile = newDeviceProfile();

  return (
    <Space orientation="vertical" style={{ width: "100%" }} size="large">
      <PageHeader
        breadcrumbRender={() => (
          <Breadcrumb
            items={[
              { title: "Network Server" },
              { title: <Link to="/device-profiles">Device Profiles</Link> },
              { title: "Add device profile" },
            ]}
          />
        )}
        title="Add device profile"
      />
      <Card>
        <DeviceProfileForm initialValues={deviceProfile} onFinish={onFinish} />
      </Card>
    </Space>
  );
}

export default CreateGlobalDeviceProfile;
